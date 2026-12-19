//! SET-09: the licenses of the bundled open-source tools. subfinder, dnsx and httpx are made by
//! ProjectDiscovery and shipped unmodified under the MIT license. The texts are the LICENSE.md of each
//! tool's pinned release tag (see `tools.lock.json`), compiled into Reconio so About can show them
//! offline. The MIT license requires this notice to travel with the software.

use crate::tools::Tool;
use serde::Serialize;
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ToolLicense {
    pub tool: Tool,
    pub license: String,
    pub holder: String,
    /// Where the tool's source is.
    pub source: String,
    pub text: String,
}

fn text(tool: Tool) -> &'static str {
    match tool {
        Tool::Subfinder => include_str!("../licenses/subfinder-LICENSE.txt"),
        Tool::Dnsx => include_str!("../licenses/dnsx-LICENSE.txt"),
        Tool::Httpx => include_str!("../licenses/httpx-LICENSE.txt"),
    }
}

pub fn all() -> Vec<ToolLicense> {
    Tool::ALL
        .iter()
        .map(|&tool| ToolLicense {
            tool,
            license: "MIT".into(),
            holder: "ProjectDiscovery, Inc.".into(),
            source: format!("https://github.com/projectdiscovery/{}", tool.name()),
            text: text(tool).replace("\r\n", "\n"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_tool_has_its_mit_text() {
        let all = all();
        assert_eq!(all.len(), Tool::ALL.len());
        for l in &all {
            assert!(l.text.starts_with("MIT License"), "{:?}", l.tool);
            assert!(l.text.contains("Copyright (c) 2021 ProjectDiscovery, Inc."), "{:?}", l.tool);
            assert!(l.text.contains("Permission is hereby granted, free of charge"), "{:?}", l.tool);
            assert!(l.text.contains("THE SOFTWARE IS PROVIDED \"AS IS\""), "{:?}", l.tool);
        }
    }

    /// The license shown must be the license pinned in tools.lock.json.
    #[test]
    fn the_lock_file_says_mit_for_every_tool() {
        let lock: serde_json::Value = serde_json::from_str(include_str!("../../tools.lock.json")).unwrap();
        for t in Tool::ALL {
            assert_eq!(lock["tools"][t.name()]["license"], "MIT", "{}", t.name());
        }
    }
}
