//! Writers that keep only part of an export: the first lines for the preview (EXP-03) and the
//! whole text for the clipboard, up to its limit (EXP-06).

use std::io::{self, Write};

/// Lines shown in the preview (EXP-03).
pub const PREVIEW_LINES: u32 = 50;
/// The most lines an export may have to be copied to the clipboard (EXP-06).
pub const CLIPBOARD_MAX_LINES: u32 = 50_000;

/// Counts every line written and keeps the first `keep` of them. With `strict`, a line beyond
/// `keep` stops the write with an error and sets `over`.
pub struct LineSink {
    keep: u32,
    strict: bool,
    bytes: Vec<u8>,
    lines: u32,
    pub over: bool,
}

impl LineSink {
    /// The first lines, and a count of all of them.
    pub fn preview() -> Self {
        LineSink { keep: PREVIEW_LINES, strict: false, bytes: Vec::new(), lines: 0, over: false }
    }

    /// Counts lines and keeps none (the size of the parts of a file that have no rows).
    pub fn counting() -> Self {
        LineSink { keep: 0, strict: false, bytes: Vec::new(), lines: 0, over: false }
    }

    /// Everything, as long as it is at most `CLIPBOARD_MAX_LINES` lines.
    pub fn clipboard() -> Self {
        LineSink { keep: CLIPBOARD_MAX_LINES, strict: true, bytes: Vec::new(), lines: 0, over: false }
    }

    /// Lines written so far.
    pub fn lines(&self) -> u32 {
        self.lines
    }

    /// The kept text, line breaks and all.
    pub fn into_text(self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }

    /// The kept lines, without their line breaks.
    pub fn kept_lines(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.bytes).split_terminator('\n').map(|l| l.trim_end_matches('\r').to_string()).collect()
    }
}

impl Write for LineSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for &b in buf {
            if self.lines < self.keep {
                self.bytes.push(b);
            }
            if b == b'\n' {
                self.lines += 1;
                if self.strict && self.lines > self.keep {
                    self.over = true;
                    return Err(io::Error::other("too many lines"));
                }
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
