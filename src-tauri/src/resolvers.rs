//! Test resolvers (SET-04): sends one DNS question to each resolver and reports which answered.
//! Settings → Resolvers then drops the ones that did not.
//!
//! The question is always an A record for `example.com`, a name reserved for documentation, so no
//! target name reaches a resolver. It runs only when the user presses the button.

use crate::error::AppResult;
use crate::settings::valid_resolver;
use serde::Serialize;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use ts_rs::TS;

/// How long a resolver has to answer (shown in the UI as "did not answer within 3 s").
pub const TIMEOUT: Duration = Duration::from_secs(3);
const NAME: &[&str] = &["example", "com"];

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ResolverResult {
    pub resolver: String,
    pub answered: bool,
    /// Milliseconds to the answer, when it answered.
    pub millis: Option<u32>,
}

/// The query: header, then `example.com` type A class IN, recursion desired.
fn query(id: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(29);
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(&[0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    for label in NAME {
        p.push(label.len() as u8);
        p.extend_from_slice(label.as_bytes());
    }
    p.extend_from_slice(&[0, 0x00, 0x01, 0x00, 0x01]);
    p
}

/// A resolver that answers sends back our id, the response flag, no error and at least one answer.
fn is_answer(packet: &[u8], id: u16) -> bool {
    let [i0, i1, f0, f1, _, _, a0, a1, ..] = *packet else { return false };
    u16::from_be_bytes([i0, i1]) == id && f0 & 0x80 != 0 && f1 & 0x0f == 0 && u16::from_be_bytes([a0, a1]) > 0
}

fn address(r: &str) -> Option<SocketAddr> {
    r.parse::<SocketAddr>().ok().or_else(|| r.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, 53)))
}

async fn ask(addr: SocketAddr, wait: Duration) -> Option<u32> {
    let bind = if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
    let sock = UdpSocket::bind(bind).await.ok()?;
    let b = uuid::Uuid::new_v4().into_bytes();
    let id = u16::from_be_bytes([b[0], b[1]]);
    let start = Instant::now();
    sock.send_to(&query(id), addr).await.ok()?;
    let mut buf = [0u8; 1500];
    // Answers from anywhere else, or for another question, are ignored until the time is up.
    tokio::time::timeout(wait, async {
        loop {
            let (n, from) = sock.recv_from(&mut buf).await.ok()?;
            if from == addr && is_answer(&buf[..n], id) {
                return Some(start.elapsed().as_millis().min(u32::MAX as u128) as u32);
            }
        }
    })
    .await
    .ok()
    .flatten()
}

/// Asks every resolver at once. The result keeps the order of `resolvers`.
pub async fn test_with(resolvers: &[String], wait: Duration) -> AppResult<Vec<ResolverResult>> {
    crate::limits::count("The resolver list", resolvers.len(), crate::limits::RESOLVERS_MAX)?;
    let tasks: Vec<_> = resolvers
        .iter()
        .map(|r| {
            let r = r.trim().to_string();
            tokio::spawn(async move {
                let millis = match address(&r).filter(|_| valid_resolver(&r)) {
                    Some(a) => ask(a, wait).await,
                    None => None,
                };
                ResolverResult { resolver: r, answered: millis.is_some(), millis }
            })
        })
        .collect();
    let mut out = Vec::with_capacity(tasks.len());
    for (t, r) in tasks.into_iter().zip(resolvers) {
        out.push(t.await.unwrap_or(ResolverResult { resolver: r.trim().to_string(), answered: false, millis: None }));
    }
    Ok(out)
}

pub async fn test(resolvers: &[String]) -> AppResult<Vec<ResolverResult>> {
    test_with(resolvers, TIMEOUT).await
}

/// SET-04: the resolvers that answered, in their original order. If none did, the list is kept as
/// it is, because an empty list cannot start a run and a failed test usually means no connection.
pub fn keep_answering(results: &[ResolverResult]) -> Vec<String> {
    let kept: Vec<String> = results.iter().filter(|r| r.answered).map(|r| r.resolver.clone()).collect();
    if kept.is_empty() { results.iter().map(|r| r.resolver.clone()).collect() } else { kept }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    /// A DNS server on localhost that answers according to `mode`, once per question.
    async fn server(mode: &'static str) -> SocketAddr {
        let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = sock.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            while let Ok((n, from)) = sock.recv_from(&mut buf).await {
                let mut r = buf[..n].to_vec();
                match mode {
                    "answer" => {
                        r[2] |= 0x80;
                        r[7] = 1;
                    }
                    "nxdomain" => {
                        r[2] |= 0x80;
                        r[3] |= 3;
                    }
                    "noanswers" => r[2] |= 0x80,
                    "wrong_id" => {
                        r[0] ^= 0xff;
                        r[2] |= 0x80;
                        r[7] = 1;
                    }
                    "junk" => r = vec![1, 2, 3],
                    _ => continue, // silent
                }
                let _ = sock.send_to(&r, from).await;
            }
        });
        addr
    }

    #[test]
    fn the_question_is_a_for_example_com() {
        let q = query(0x1234);
        assert_eq!(&q[..2], &[0x12, 0x34]);
        assert_eq!(&q[12..], b"\x07example\x03com\x00\x00\x01\x00\x01");
        assert_eq!(q.len(), 29);
    }

    #[tokio::test]
    async fn only_a_real_answer_counts() {
        let wait = Duration::from_millis(400);
        for (mode, expect) in [("answer", true), ("nxdomain", false), ("noanswers", false), ("wrong_id", false), ("junk", false), ("silent", false)] {
            let a = server(mode).await;
            let r = test_with(&[a.to_string()], wait).await.unwrap();
            assert_eq!(r[0].answered, expect, "{mode}");
            assert_eq!(r[0].millis.is_some(), expect, "{mode}");
        }
    }

    #[tokio::test]
    async fn results_keep_the_order_and_bad_addresses_do_not_answer() {
        let good = server("answer").await.to_string();
        let silent = server("silent").await.to_string();
        let list = vec![silent.clone(), good.clone(), "dns.google".to_string(), " ".to_string()];
        let r = test_with(&list, Duration::from_millis(400)).await.unwrap();
        assert_eq!(r.iter().map(|x| x.answered).collect::<Vec<_>>(), [false, true, false, false]);
        assert_eq!(r[0].resolver, silent);
        // Answering ones stay, the others are dropped.
        assert_eq!(keep_answering(&r), vec![good]);
    }

    #[test]
    fn a_failed_test_never_empties_the_list() {
        let r = vec![
            ResolverResult { resolver: "1.1.1.1".into(), answered: false, millis: None },
            ResolverResult { resolver: "8.8.8.8".into(), answered: false, millis: None },
        ];
        assert_eq!(keep_answering(&r), vec!["1.1.1.1", "8.8.8.8"]);
    }

    #[tokio::test]
    async fn the_list_has_a_limit() {
        let many: Vec<String> = (0..=crate::limits::RESOLVERS_MAX).map(|i| format!("10.0.0.{}", i % 250 + 1)).collect();
        assert_eq!(test_with(&many, Duration::from_millis(10)).await.unwrap_err().code, ErrorCode::TooLarge);
    }

    #[test]
    fn addresses_default_to_port_53() {
        assert_eq!(address("1.1.1.1"), Some("1.1.1.1:53".parse().unwrap()));
        assert_eq!(address("1.1.1.1:5353"), Some("1.1.1.1:5353".parse().unwrap()));
        assert_eq!(address("[2606:4700::1111]:53"), Some("[2606:4700::1111]:53".parse().unwrap()));
        assert_eq!(address("2606:4700::1111"), Some("[2606:4700::1111]:53".parse().unwrap()));
        assert_eq!(address("example.com"), None);
    }
}
