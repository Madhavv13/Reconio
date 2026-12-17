//! Run profiles (RUN-02). A profile is a versioned JSON document saved with every run, so each
//! run's configuration can be reproduced. Limits come from Settings → Tools (§11.5).

use crate::program::{CapsView, ProgramRules};
use crate::settings::Settings;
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

    /// What the pipeline bar and run details say about the program caps. None when there are none,
    /// or when nothing is probed: the caps change only the probe stage (§11.2).
    pub fn caps(&self) -> Option<CapsView> {
        self.probe.enabled.then(|| self.program.caps(self.probe.rate)).flatten()
    }

    /// `caps` of a profile saved with a run.
    pub fn caps_of(saved: &str) -> Option<CapsView> {
        serde_json::from_str::<Profile>(saved).ok()?.caps()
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
        let mut kv = vec![
            ("Sources".to_string(), sources.to_string()),
            ("Bruteforce".to_string(), "Off, not available yet".to_string()),
        ];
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
}
