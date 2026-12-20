//! Run profiles (RUN-02). A profile is a versioned JSON document saved with every run, so each
//! run's configuration can be reproduced. Limits come from Settings → Tools (§11.5).

use crate::error::{AppError, AppResult, ErrorCode};
use crate::program::{CapsView, Header, ProgramProfile, ProgramRules};
use crate::settings::{Settings, ToolLimits};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const PROFILE_VERSION: u32 = 1;
pub const DEFAULT_PORTS: &[u16] = &[80, 443];
pub const THOROUGH_PORTS: &[u16] = &[80, 443, 8080, 8443, 8000, 8888, 3000, 5000, 9443];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum ProfileName {
    Default,
    Passive,
    Thorough,
}

impl ProfileName {
    pub const ALL: [ProfileName; 3] = [ProfileName::Default, ProfileName::Passive, ProfileName::Thorough];
    pub fn label(self) -> &'static str {
        match self {
            ProfileName::Default => "Default",
            ProfileName::Passive => "Passive only",
            ProfileName::Thorough => "Thorough",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnumerateCfg {
    pub tool: String,
    /// subfinder `-all`.
    pub all: bool,
    pub threads: u32,
    pub timeout: u32,
    pub rate: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BruteforceCfg {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveCfg {
    pub tool: String,
    pub threads: u32,
    pub rate: u32,
    pub retry: u32,
    pub records: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeCfg {
    pub enabled: bool,
    pub tool: String,
    pub threads: u32,
    pub rate: u32,
    pub timeout: u32,
    pub ports: Vec<u16>,
    /// Always false: a redirect could lead to an out-of-scope host (§11.2).
    pub follow_redirects: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkCfg {
    /// Hosts per resolve chunk (§11.4).
    pub resolve_size: usize,
    /// Hosts per probe chunk.
    pub probe_size: usize,
    /// Seconds to wait for a chunk to fill before it starts anyway.
    pub wait_s: u64,
    /// Chunks running at once per stage.
    pub parallel: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub name: ProfileName,
    pub version: u32,
    pub enumerate: EnumerateCfg,
    pub bruteforce: BruteforceCfg,
    pub resolve: ResolveCfg,
    pub probe: ProbeCfg,
    pub chunk: ChunkCfg,
    pub resolvers: Vec<String>,
    /// The engagement's program caps and headers when the run started (ENG-10). Saved here so
    /// Resume sends the same values and run details can list them. Runs saved before schema v3
    /// have none.
    #[serde(default)]
    pub program: ProgramRules,
}

impl Profile {
    pub fn build(name: ProfileName, s: &Settings) -> Profile {
        let t = &s.tools;
        Profile {
            name,
            version: PROFILE_VERSION,
            enumerate: EnumerateCfg {
                tool: "subfinder".into(),
                all: name == ProfileName::Thorough,
                threads: t.subfinder.threads,
                timeout: t.subfinder.timeout,
                rate: t.subfinder.rate_limit,
            },
            // RUN-15 is not built yet: bruteforce stays off in every profile.
            bruteforce: BruteforceCfg { enabled: false },
            resolve: ResolveCfg {
                tool: "dnsx".into(),
                threads: t.dnsx.threads,
                rate: t.dnsx.rate_limit,
                retry: 2,
                records: vec!["a".into(), "aaaa".into(), "cname".into()],
            },
            probe: ProbeCfg {
                enabled: name != ProfileName::Passive,
                tool: "httpx".into(),
                threads: t.httpx.threads,
                rate: t.httpx.rate_limit,
                timeout: t.httpx.timeout,
                ports: if name == ProfileName::Thorough { THOROUGH_PORTS.to_vec() } else { DEFAULT_PORTS.to_vec() },
                follow_redirects: false,
            },
            chunk: ChunkCfg { resolve_size: 1000, probe_size: 100, wait_s: 2, parallel: s.performance.chunks_per_stage },
            resolvers: s.resolvers.clone(),
            program: ProgramRules::default(),
        }
    }

    /// The profile saved with a run, read back to resume it. Saved JSON is not trusted: a run
    /// that is resumed sends the saved resolvers, rates, ports and headers to the tools, so each
    /// value is checked again with the validators that checked it when it was entered
    /// (`Settings::validate` for the limits and resolvers, `program::checked` for the headers).
    /// A profile that does not read or does not pass refuses the resume; it is never replaced by
    /// a default one, which would resume the run with limits nobody chose.
    pub fn from_saved(saved: &str) -> AppResult<Profile> {
        let damaged = |why: String| {
            AppError::new(
                ErrorCode::RunBlocked,
                format!("The profile saved with this run is damaged ({why}), so the run cannot be resumed safely. Start a new run instead."),
            )
        };
        let p: Profile = serde_json::from_str(saved).map_err(|e| damaged(e.to_string()))?;
        p.validate().map_err(damaged)?;
        Ok(p)
    }

    fn validate(&self) -> Result<(), String> {
        if self.version == 0 || self.version > PROFILE_VERSION {
            return Err(format!("profile version {} is not one this version of Reconio knows", self.version));
        }
        if self.enumerate.tool != "subfinder" || self.resolve.tool != "dnsx" || self.probe.tool != "httpx" {
            return Err("it names a tool Reconio does not run".into());
        }
        if self.probe.follow_redirects {
            return Err("it follows redirects, which a run never does".into());
        }
        if self.bruteforce.enabled {
            return Err("it turns bruteforce on, which this version does not have".into());
        }
        if self.probe.ports.is_empty() || self.probe.ports.len() > 50 || self.probe.ports.contains(&0) {
            return Err("its port list is empty, too long or has port 0".into());
        }
        if self.resolve.retry > 10 {
            return Err(format!("dnsx would retry {} times", self.resolve.retry));
        }
        if !(1..=100_000).contains(&self.chunk.resolve_size) || !(1..=100_000).contains(&self.chunk.probe_size) || self.chunk.wait_s > 3_600 {
            return Err("its chunk sizes are out of range".into());
        }
        // The limits and resolvers: the same ranges and the same resolver check as Settings.
        let mut s = Settings::default();
        let limits = |threads: u32, rate_limit: u32, timeout: u32| ToolLimits { threads, rate_limit, timeout };
        s.tools.subfinder = limits(self.enumerate.threads, self.enumerate.rate, self.enumerate.timeout);
        s.tools.dnsx = limits(self.resolve.threads, self.resolve.rate, s.tools.dnsx.timeout);
        s.tools.httpx = limits(self.probe.threads, self.probe.rate, self.probe.timeout);
        s.performance.chunks_per_stage = self.chunk.parallel;
        s.resolvers = self.resolvers.clone();
        s.validate().map_err(|e| e.message)?;
        if s.resolvers != self.resolvers {
            return Err("its resolver list is not in the form Settings saves".into());
        }
        // The program's cap and headers: the same check as the Program form. The User-Agent is kept
        // as the first header (`ProgramRules::resolve`), so it is read from there.
        let mut headers = self.program.headers.clone();
        let ua = headers.iter().position(|h| h.name.eq_ignore_ascii_case("user-agent")).map(|i| headers.remove(i));
        if ua.is_some() && !self.program.has_user_agent() {
            return Err("its User-Agent is not where it belongs".into());
        }
        let input = ProgramProfile {
            rate_cap: self.program.rate_cap,
            rate_unit: self.program.rate_unit,
            headers: headers.clone(),
            user_agent: ua.as_ref().map(|h: &Header| h.value.clone()),
            ..Default::default()
        };
        let clean = crate::program::checked(&input).map_err(|issues| issues[0].message.clone())?;
        if clean.headers != headers || clean.user_agent != input.user_agent {
            return Err("a program header is not in the form the Program form saves".into());
        }
        Ok(())
    }

    /// What the pipeline bar and run details say about the program caps. None when there are none,
    /// or when nothing is probed: the caps change only the probe stage (§11.2).
    pub fn caps(&self) -> Option<CapsView> {
        self.probe.enabled.then(|| self.program.caps(self.probe.rate)).flatten()
    }

    /// `caps` of a profile saved with a run. A profile that is damaged is an error, not "no caps":
    /// the screen would otherwise say a run had no program limits when it may have had.
    pub fn caps_of(saved: &str) -> AppResult<Option<CapsView>> {
        Ok(Profile::from_saved(saved)?.caps())
    }

    pub fn ports(&self) -> String {
        self.probe.ports.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(",")
    }

    /// What the profile does, in the words of the Pipeline screen.
    pub fn view(&self) -> ProfileView {
        let rate = |r: u32| if r == 0 { "no limit".to_string() } else { format!("{r}/s") };
        let (hint, sources) = match self.name {
            ProfileName::Default => ("subfinder with default sources, dnsx, then httpx on ports 80 and 443.", "Default (no -all)"),
            ProfileName::Passive => ("subfinder and dnsx only. No HTTP request is sent to the target.", "Default (no -all)"),
            ProfileName::Thorough => ("All passive sources and a wider port list. Slower and louder.", "All (-all)"),
        };
        let mut kv = vec![("Sources".to_string(), sources.to_string()), ("Bruteforce".to_string(), "Off, not available yet".to_string())];
        if self.probe.enabled {
            kv.push(("Ports".into(), self.ports()));
        } else {
            kv.push(("Ports".into(), "None, probe is off".into()));
        }
        kv.push(("dnsx".into(), format!("{} threads, {}", self.resolve.threads, rate(self.resolve.rate))));
        if self.probe.enabled {
            kv.push(("httpx".into(), format!("{} threads, {}, {} s timeout", self.probe.threads, rate(self.probe.rate), self.probe.timeout)));
            kv.push(("Redirects".into(), "Recorded, never followed".into()));
        } else {
            kv.push(("httpx".into(), "Off".into()));
            kv.push(("Redirects".into(), "Not applicable".into()));
        }
        ProfileView { name: self.name, label: self.name.label().into(), hint: hint.into(), kv }
    }
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ProfileView {
    pub name: ProfileName,
    pub label: String,
    pub hint: String,
    pub kv: Vec<(String, String)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_follow_the_prd() {
        let s = Settings::default();
        let d = Profile::build(ProfileName::Default, &s);
        assert!(d.probe.enabled && !d.enumerate.all && !d.probe.follow_redirects);
        assert_eq!(d.ports(), "80,443");
        let p = Profile::build(ProfileName::Passive, &s);
        assert!(!p.probe.enabled);
        let t = Profile::build(ProfileName::Thorough, &s);
        assert!(t.enumerate.all);
        assert_eq!(t.probe.ports.len(), 9);
        for name in ProfileName::ALL {
            let pr = Profile::build(name, &s);
            assert!(!pr.bruteforce.enabled, "bruteforce is not built yet");
            let json = serde_json::to_string(&pr).unwrap();
            assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), pr, "profiles round-trip as JSON");
        }
    }

    fn saved(f: impl FnOnce(&mut serde_json::Value)) -> String {
        let mut v = serde_json::to_value(Profile::build(ProfileName::Default, &Settings::default())).unwrap();
        f(&mut v);
        v.to_string()
    }

    #[test]
    fn a_saved_profile_is_checked_before_it_is_used_again() {
        let ok = saved(|_| {});
        assert_eq!(Profile::from_saved(&ok).unwrap(), Profile::build(ProfileName::Default, &Settings::default()));
        assert!(Profile::caps_of(&ok).unwrap().is_none());
        let bad: Vec<(&str, String)> = vec![
            ("not json", "{ nope".into()),
            ("a missing field", saved(|v| _ = v.as_object_mut().unwrap().remove("probe"))),
            ("threads over the range", saved(|v| v["probe"]["threads"] = 100_000.into())),
            ("a zero rate for dnsx", saved(|v| v["resolve"]["rate"] = 0.into())),
            ("a timeout over the range", saved(|v| v["enumerate"]["timeout"] = 9_999.into())),
            ("no resolvers", saved(|v| v["resolvers"] = serde_json::json!([]))),
            ("a resolver that is a flag", saved(|v| v["resolvers"] = serde_json::json!(["-o /etc/passwd"]))),
            ("a resolver with a comma", saved(|v| v["resolvers"] = serde_json::json!(["1.1.1.1,8.8.8.8"]))),
            ("port 0", saved(|v| v["probe"]["ports"] = serde_json::json!([0, 80]))),
            ("no ports", saved(|v| v["probe"]["ports"] = serde_json::json!([]))),
            ("redirects followed", saved(|v| v["probe"]["follow_redirects"] = true.into())),
            ("a future version", saved(|v| v["version"] = 99.into())),
            ("another tool", saved(|v| v["probe"]["tool"] = "curl".into())),
            ("a header with a line break", saved(|v| v["program"]["headers"] = serde_json::json!([{"name": "X-A", "value": "a\r\nHost: evil"}]))),
            ("a header name that is a flag", saved(|v| v["program"]["headers"] = serde_json::json!([{"name": "-o", "value": "a"}]))),
            ("a refused header", saved(|v| v["program"]["headers"] = serde_json::json!([{"name": "Host", "value": "evil.example"}]))),
            ("a rate cap of zero", saved(|v| v["program"]["rate_cap"] = 0.into())),
        ];
        for (what, json) in bad {
            let e = Profile::from_saved(&json).expect_err(what);
            assert_eq!(e.code, ErrorCode::RunBlocked, "{what}");
            assert!(e.message.contains("damaged"), "{what}: {}", e.message);
            assert!(Profile::caps_of(&json).is_err(), "{what}: caps_of does not answer 'no caps' for a damaged profile");
        }
    }

    #[test]
    fn a_profile_with_program_rules_is_accepted() {
        let json = saved(|v| {
            v["program"] = serde_json::json!({"rate_cap": 5, "rate_unit": "second", "headers": [
                {"name": "User-Agent", "value": "bb-hunter"}, {"name": "X-Bug-Bounty", "value": "me"}]});
        });
        let p = Profile::from_saved(&json).unwrap();
        assert_eq!(p.program.headers.len(), 2);
        assert!(Profile::caps_of(&json).unwrap().is_some());
    }
}
