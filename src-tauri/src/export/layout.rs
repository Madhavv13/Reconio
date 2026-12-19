//! How rows are written in each format (PRD §14). Rows go straight to the writer one at a
//! time, so a large export never sits in memory whole.

use super::records::Cell;
use super::Format;
use std::borrow::Cow;
use std::io::{self, Write};

/// The `meta` header of a JSON export. It names the engagement and the query and nothing from
/// the program profile (ENG-09, ENG-10).
pub struct Meta<'a> {
    pub engagement: &'a str,
    pub view: &'a str,
    pub preset: &'a str,
    pub filter: &'a str,
    pub exported_at: &'a str,
    pub reconio: &'a str,
}

/// One export being written: `begin`, then `row` for each row, then `end`.
pub struct Layout<'a> {
    format: Format,
    columns: &'static [&'static str],
    meta: Meta<'a>,
    rows: u32,
}

impl<'a> Layout<'a> {
    pub fn new(format: Format, columns: &'static [&'static str], meta: Meta<'a>) -> Self {
        Layout { format, columns, meta, rows: 0 }
    }

    pub fn begin(&mut self, w: &mut dyn Write) -> io::Result<()> {
        match self.format {
            Format::Txt | Format::Jsonl => Ok(()),
            Format::Csv => {
                let header: Vec<Cow<str>> = self.columns.iter().map(|c| csv_field(c)).collect();
                write!(w, "{}\r\n", header.join(","))
            }
            Format::Json => {
                let m = &self.meta;
                writeln!(w, "{{\n  \"meta\": {{")?;
                writeln!(w, "    \"engagement\": {},", json(m.engagement))?;
                writeln!(w, "    \"view\": {},", json(m.view))?;
                writeln!(w, "    \"preset\": {},", json(m.preset))?;
                writeln!(w, "    \"filter\": {},", json(m.filter))?;
                writeln!(w, "    \"exported_at\": {},", json(m.exported_at))?;
                writeln!(w, "    \"reconio\": {}\n  }},", json(m.reconio))?;
                write!(w, "  \"rows\": [")
            }
            Format::Md => {
                writeln!(w, "| {} |", self.columns.join(" | "))?;
                writeln!(w, "|{}", "---|".repeat(self.columns.len()))
            }
        }
    }

    pub fn row(&mut self, w: &mut dyn Write, cells: &[Cell]) -> io::Result<()> {
        debug_assert_eq!(cells.len(), self.columns.len());
        match self.format {
            Format::Txt => writeln!(w, "{}", line_safe(&text(&cells[0], ";"))),
            Format::Csv => {
                let fields: Vec<String> = cells.iter().map(|c| csv_field(&guard_formula(text(c, ";"))).into_owned()).collect();
                write!(w, "{}\r\n", fields.join(","))
            }
            Format::Json => {
                w.write_all(if self.rows == 0 { b"\n    " } else { b",\n    " })?;
                self.object(w, cells)
            }
            Format::Jsonl => {
                self.object(w, cells)?;
                w.write_all(b"\n")
            }
            Format::Md => {
                let fields: Vec<String> = cells.iter().map(|c| md_cell(&text(c, ", "))).collect();
                writeln!(w, "| {} |", fields.join(" | "))
            }
        }?;
        self.rows += 1;
        Ok(())
    }

    pub fn end(&mut self, w: &mut dyn Write) -> io::Result<()> {
        match self.format {
            Format::Json if self.rows == 0 => writeln!(w, "]\n}}"),
            Format::Json => writeln!(w, "\n  ]\n}}"),
            _ => Ok(()),
        }
    }

    /// One row as a single-line JSON object with the columns in order.
    fn object(&self, w: &mut dyn Write, cells: &[Cell]) -> io::Result<()> {
        w.write_all(b"{")?;
        for (i, (name, cell)) in self.columns.iter().zip(cells).enumerate() {
            if i > 0 {
                w.write_all(b",")?;
            }
            write!(w, "{}:", json(name))?;
            serde_json::to_writer(&mut *w, cell).map_err(io::Error::other)?;
        }
        w.write_all(b"}")
    }
}

/// A string as a JSON string literal.
fn json(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// A cell as text. A list is joined with `sep`.
fn text(cell: &Cell, sep: &str) -> String {
    match cell {
        Cell::Null => String::new(),
        Cell::Bool(b) => b.to_string(),
        Cell::Int(n) => n.to_string(),
        Cell::Text(s) => s.clone(),
        Cell::List(v) => v.join(sep),
    }
}

/// One value per line in a text file: a line break inside a value would make two lines.
fn line_safe(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

/// A spreadsheet reads a cell that starts with `=`, `+`, `-` or `@` as a formula, and some also
/// a leading tab or carriage return (OWASP). A leading `'` makes it plain text (PRD §14, §15.1).
fn guard_formula(s: String) -> String {
    if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s }
}

/// RFC 4180: a field with a comma, a quote or a line break is quoted, and quotes are doubled.
fn csv_field(s: &str) -> Cow<'_, str> {
    if s.contains([',', '"', '\r', '\n']) { Cow::Owned(format!("\"{}\"", s.replace('"', "\"\""))) } else { Cow::Borrowed(s) }
}

/// A Markdown table cell. `|` and `\` are escaped so a value can't end its cell, line breaks
/// become spaces, and `<` and `>` become entities so a page title can't inject HTML into a
/// report (PRD §15.1).
fn md_cell(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '|' => out.push_str("\\|"),
            '\\' => out.push_str("\\\\"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' | '\n' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}
