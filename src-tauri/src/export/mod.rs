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
//! exactly the rows the view shows (EXP-01), less the hosts still waiting for a scope decision,
//! which the views show with a tag and which the preview counts (`Preview::pending`). Results
//! hidden by scope are in neither the views nor the export (EXP-04, SCOPE-07, SCOPE-10); the
//! visibility rule is the one `results::Audience::Shared` defines, shared with copy. Rows go
//! straight to the writer in chunks, so 100,000 rows never sit in memory whole (EXP-05).
//!
//! An export reads one snapshot (`Spec::as_of`, the same cut the views use, RES-10): the preview, the
//! clipboard text and the file of one choice hold the same rows even while a run adds more. The
//! preview counts rows and lines with COUNT queries and writes only its first 50 rows, so changing
//! an option costs the same on 100,000 rows as on 100.

mod file;
mod layout;
mod records;
mod sink;
#[cfg(test)]
mod tests;

pub use file::{default_name, write_atomic};

use crate::error::{AppError, AppResult, ErrorCode};
use crate::results::{self, Audience, Source, View};
use layout::{Layout, Meta};
use records::Cell;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sink::{CLIPBOARD_MAX_LINES, LineSink, PREVIEW_LINES};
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
    /// The snapshot to read, as `ResultsPage::snapshot` and `Preview::snapshot` give it (it names its
    /// view). None reads the newest rows and pins them with `pinned`.
    #[serde(default)]
    #[ts(type = "number | null", optional)]
    pub as_of: Option<i64>,
}

impl Spec {
    /// This spec with its snapshot fixed: the one given, checked against the view, or the newest.
    /// Count, dialog and write all use the pinned spec, so they agree.
    pub fn pinned(&self, c: &Connection) -> AppResult<Spec> {
        Ok(Spec { as_of: Some(results::snapshot(c, self.view, self.as_of)?), ..self.clone() })
    }

    /// The rows this export reads.
    fn source(&self) -> Source<'_> {
        Source { view: self.view, filter: &self.filter, as_of: self.as_of, audience: Audience::Shared, extra: self.conditions() }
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

    /// Fixed SQL conditions on top of the shared ones (hidden and pending hosts are left out by
    /// `results::Audience::Shared`, EXP-04).
    fn conditions(&self) -> &'static [&'static str] {
        // httpx rows with no response, and wildcard answers, are no use as scan targets.
        const SCANNABLE: &str = "s.wildcard = 0 AND h.error IS NULL AND h.status_code > 0";
        if self.preset == Preset::Nuclei { &[SCANNABLE] } else { &[] }
    }

    /// Host lists hold each host once, whatever the view.
    fn lists_hosts(&self) -> bool {
        self.preset == Preset::Hosts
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
    /// Hosts in this view and filter that are still waiting for a scope decision. The view shows
    /// them; the export leaves them out.
    pub pending: u32,
    /// The snapshot the counts and lines are from. Pass it back as `Spec::as_of` so the clipboard
    /// and the file hold what the preview showed.
    #[ts(type = "number")]
    pub snapshot: i64,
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
    if record_count(c, spec)? == 0 {
        return Err(invalid("Nothing to export. The view and its filter have no rows."));
    }
    Ok(())
}

/// How many records the export holds, by COUNT query: hosts for a host list, rows otherwise.
fn record_count(c: &Connection, spec: &Spec) -> AppResult<u32> {
    if spec.lists_hosts() { results::count_hosts(c, &spec.source()) } else { results::count_rows(c, &spec.source()) }
}

/// The layout of an export, with the `meta` header a JSON file starts with.
fn layout<'a>(spec: &'a Spec, ctx: &'a Context, exported_at: &'a str) -> Layout<'a> {
    let meta = Meta {
        engagement: &ctx.engagement,
        view: spec.view.as_str(),
        preset: spec.preset.slug(),
        filter: spec.filter.trim(),
        exported_at,
        reconio: env!("CARGO_PKG_VERSION"),
    };
    Layout::new(spec.format, records::columns(spec.view, spec.preset), meta)
}

/// How many lines the whole file has, without writing it: the lines of an empty export, or of one
/// with a single row, plus one line for every further row. Every format writes exactly one line per
/// row (a line break inside a value is replaced, see `export::layout`).
fn file_lines(spec: &Spec, ctx: &Context, records: u32) -> AppResult<u32> {
    let exported_at = crate::time::rfc3339(ctx.exported_at);
    let mut layout = layout(spec, ctx, &exported_at);
    let mut sink = LineSink::counting();
    layout.begin(&mut sink)?;
    let rows = records.min(1);
    for _ in 0..rows {
        layout.row(&mut sink, &vec![Cell::Null; records::columns(spec.view, spec.preset).len()])?;
    }
    layout.end(&mut sink)?;
    Ok(sink.lines() + records.saturating_sub(rows))
}

/// The first 50 lines and the line count (EXP-03). Counts come from COUNT queries and only the
/// first 50 rows are written, so the preview of a large export is as quick as a small one.
pub fn preview(c: &Connection, spec: &Spec, ctx: &Context) -> AppResult<Preview> {
    spec.check()?;
    let spec = spec.pinned(c)?;
    let records = record_count(c, &spec)?;
    let pending = results::count_pending(c, &spec.source())?;
    let mut sink = LineSink::preview();
    // Every row is at least one line, so 50 rows hold the first 50 lines.
    write_rows(c, &spec, ctx, &mut sink, Some(PREVIEW_LINES))?;
    Ok(Preview {
        file_name: default_name(&ctx.engagement, &spec),
        total_lines: file_lines(&spec, ctx, records)?,
        lines: sink.kept_lines(),
        records,
        pending,
        snapshot: spec.as_of.unwrap_or_default(),
    })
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
    // One snapshot for the whole file, even if the caller did not pin one.
    write_rows(c, &spec.pinned(c)?, ctx, out, None)
}

/// The writing itself, for at most `limit` rows when one is given (the preview).
fn write_rows(c: &Connection, spec: &Spec, ctx: &Context, out: &mut dyn Write, limit: Option<u32>) -> AppResult<u32> {
    spec.check()?;
    let exported_at = crate::time::rfc3339(ctx.exported_at);
    let mut layout = layout(spec, ctx, &exported_at);
    layout.begin(out)?;
    let mut count = 0u32;
    if spec.lists_hosts() {
        // Sorted and de-duplicated by the database: a Live host with three URLs is one host.
        results::stream_hosts(c, &spec.source(), limit, |hosts| {
            for host in hosts {
                layout.row(out, &[Cell::Text(host)])?;
                count += 1;
            }
            Ok(())
        })?;
    } else {
        results::stream(c, &spec.source(), limit, |rows| {
            for cells in records::cells(&rows, spec.preset) {
                layout.row(out, &cells)?;
                count += 1;
            }
            Ok(())
        })?;
    }
    layout.end(out)?;
    Ok(count)
}
