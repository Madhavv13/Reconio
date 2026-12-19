//! Export (PRD §7.6, §14; EXP-01 to EXP-06).
//!
//! An export is a view with its filter, written as a preset in a format. The preset says which
//! rows and columns, the format says how they are written:
//!
//! | Preset | Rows and columns | Views |
//! |---|---|---|
//! | Host list | one `host` column, unique and sorted | any |
//! | URL list | one `url` column, default port left out | Live hosts |
//! | Nuclei-ready | as URL list, without error and wildcard rows | Live hosts |
//! | Full CSV | every column of the view | any |
//!
//! Every format holds any preset except plain text, which has one value per line and so holds
//! only the three lists. A combination that does not hold is refused with the reason (`Spec::check`).
//!
//! Rows are read with `results::stream`, the same query layer as the views, so an export holds
//! exactly the rows the view shows (EXP-01). Results hidden by scope and hosts still waiting for
//! a scope decision are never exported (EXP-04, SCOPE-07, SCOPE-10). Rows go straight to the
//! writer in chunks, so 100,000 rows never sit in memory whole (EXP-05).

mod file;
mod layout;
mod records;
mod sink;
#[cfg(test)]
mod tests;

pub use file::{default_name, write_atomic};

use crate::error::{AppError, AppResult, ErrorCode};
use crate::results::{self, View};
use layout::{Layout, Meta};
use records::Cell;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sink::{CLIPBOARD_MAX_LINES, LineSink};
use std::collections::BTreeSet;
use std::io::Write;
use ts_rs::TS;

/// Which rows and columns an export holds (EXP-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, rename = "ExportPreset")]
pub enum Preset {
    Hosts,
    Urls,
    Nuclei,
    Csv,
}

impl Preset {
    /// The preset's part of a file name.
    pub fn slug(self) -> &'static str {
        match self {
            Preset::Hosts => "hosts",
            Preset::Urls => "urls",
            Preset::Nuclei => "nuclei",
            Preset::Csv => "csv",
        }
    }
}

/// How an export is written (EXP-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, rename = "ExportFormat")]
pub enum Format {
    Txt,
    Csv,
    Json,
    Jsonl,
    Md,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Txt => "txt",
            Format::Csv => "csv",
            Format::Json => "json",
            Format::Jsonl => "jsonl",
            Format::Md => "md",
        }
    }

    /// The file type name the save dialog shows.
    pub fn label(self) -> &'static str {
        match self {
            Format::Txt => "Text file",
            Format::Csv => "CSV file",
            Format::Json => "JSON file",
            Format::Jsonl => "JSON Lines file",
            Format::Md => "Markdown file",
        }
    }
}

/// What the webview asks for. It names a view, a filter, a preset and a format; the core builds
/// the SQL and chooses the file.
#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export, rename = "ExportSpec")]
pub struct Spec {
    pub view: View,
    /// The view's filter in the §13 language; the core checks it again.
    #[serde(default)]
    pub filter: String,
    pub preset: Preset,
    pub format: Format,
}

impl Spec {
    /// The view's part of a file name.
    pub fn view_slug(&self) -> &'static str {
        match self.view {
            View::Subdomains => "subdomains",
            View::Resolved => "resolved",
            View::Live => "live",
        }
    }

    /// Refuses a combination that has no meaning, with what to do instead.
    pub fn check(&self) -> AppResult<()> {
        if matches!(self.preset, Preset::Urls | Preset::Nuclei) && self.view != View::Live {
            return Err(invalid("URL lists come from Live hosts. Choose Live hosts, or pick Host list or Full CSV."));
        }
        if self.preset == Preset::Csv && self.format == Format::Txt {
            return Err(invalid(
                "A text file holds one value per line, so it can't hold every column. Pick csv, json, jsonl or md, or choose Host list or URL list.",
            ));
        }
        Ok(())
    }

    /// Fixed SQL conditions that keep hidden rows out of the export (EXP-04).
    fn conditions(&self) -> &'static [&'static str] {
        // Hidden by a scope change (SCOPE-07), or a host whose scope is not decided yet (SCOPE-10).
        const VISIBLE: &str = "s.hidden_by_scope = 0 AND s.scope_state = 'in'";
        // httpx rows with no response, and wildcard answers, are no use as scan targets.
        const SCANNABLE: &str = "s.wildcard = 0 AND h.error IS NULL AND h.status_code > 0";
        if self.preset == Preset::Nuclei { &[VISIBLE, SCANNABLE] } else { &[VISIBLE] }
    }
}

fn invalid(message: &str) -> AppError {
    AppError::new(ErrorCode::Invalid, message)
}

/// What an export says about itself: the `meta` header of a JSON export.
pub struct Context {
    pub engagement: String,
    /// Unix time in seconds.
    pub exported_at: i64,
}

/// The first lines of an export and its size (EXP-03).
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export, rename = "ExportPreview")]
pub struct Preview {
    /// The name the file gets in the save dialog: `<engagement>-<view>-<preset>.<format>`.
    pub file_name: String,
    /// The first 50 lines.
    pub lines: Vec<String>,
    /// All lines of the export.
    pub total_lines: u32,
    /// Rows, hosts or URLs the export holds.
    pub records: u32,
}

/// An export as text for the clipboard (EXP-06).
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export, rename = "ExportText")]
pub struct Text {
    pub text: String,
    pub records: u32,
}

/// Refuses an export with no rows: saving or copying it would give an empty file or clipboard.
pub fn ensure_rows(c: &Connection, spec: &Spec) -> AppResult<()> {
    spec.check()?;
    if results::count_rows(c, spec.view, &spec.filter, spec.conditions())? == 0 {
        return Err(invalid("Nothing to export. The view and its filter have no rows."));
    }
    Ok(())
}

/// The first 50 lines and the line count (EXP-03). It runs the whole export into a writer that
/// keeps only the lines it needs, so the preview is exactly the start of the file.
pub fn preview(c: &Connection, spec: &Spec, ctx: &Context) -> AppResult<Preview> {
    let mut sink = LineSink::preview();
    let records = write(c, spec, ctx, &mut sink)?;
    Ok(Preview { file_name: default_name(&ctx.engagement, spec), total_lines: sink.lines(), lines: sink.kept_lines(), records })
}

/// The export as text, if it has at most 50,000 lines (EXP-06).
pub fn clipboard(c: &Connection, spec: &Spec, ctx: &Context) -> AppResult<Text> {
    let mut sink = LineSink::clipboard();
    match write(c, spec, ctx, &mut sink) {
        Ok(records) => Ok(Text { text: sink.into_text(), records }),
        Err(_) if sink.over => Err(invalid(&format!(
            "This export has more than {} lines, which is more than the clipboard can take. Save it as a file instead.",
            crate::pipeline::orchestrator::fmt_n(u64::from(CLIPBOARD_MAX_LINES))
        ))),
        Err(e) => Err(e),
    }
}

/// Writes an export and returns how many records it holds (EXP-01).
pub fn write(c: &Connection, spec: &Spec, ctx: &Context, out: &mut dyn Write) -> AppResult<u32> {
    spec.check()?;
    let exported_at = crate::time::rfc3339(ctx.exported_at);
    let meta = Meta {
        engagement: &ctx.engagement,
        view: spec.view_slug(),
        preset: spec.preset.slug(),
        filter: spec.filter.trim(),
        exported_at: &exported_at,
        reconio: env!("CARGO_PKG_VERSION"),
    };
    let mut layout = Layout::new(spec.format, records::columns(spec.view, spec.preset), meta);
    layout.begin(out)?;
    let mut count = 0u32;
    // Live hosts has a row per URL, so its host list is the set of hosts, sorted. The other
    // views have one row per host in host order already.
    let dedupe = spec.preset == Preset::Hosts && spec.view == View::Live;
    let mut hosts = BTreeSet::new();
    results::stream(c, spec.view, &spec.filter, spec.conditions(), |rows| {
        for cells in records::cells(&rows, spec.preset) {
            if dedupe {
                if let Some(Cell::Text(host)) = cells.into_iter().next() {
                    hosts.insert(host);
                }
            } else {
                layout.row(out, &cells)?;
                count += 1;
            }
        }
        Ok(())
    })?;
    for host in hosts {
        layout.row(out, &[Cell::Text(host)])?;
        count += 1;
    }
    layout.end(out)?;
    Ok(count)
}
