//! Size limits on what the webview may send (PRD §15.1). The core does not trust the UI to keep a
//! paste, a file or a list small: a limit is checked where the text arrives, before it is parsed,
//! copied into a database or sent back, and the error says what the limit is.

use crate::error::{AppError, AppResult, ErrorCode};

/// Scope text from the boxes or a file (in-scope and out-of-scope together).
pub const SCOPE_TEXT_MAX: usize = 2 * 1024 * 1024;
/// A scope rule's note.
pub const RULE_NOTE_MAX: usize = 500;
/// A file name that comes with an import.
pub const FILE_NAME_MAX: usize = 260;
/// An engagement's client field.
pub const CLIENT_MAX: usize = 200;
/// An engagement's notes.
pub const NOTES_MAX: usize = 20_000;
/// A name the user types to confirm, or a host or URL typed into the scope test.
pub const SHORT_INPUT_MAX: usize = 4 * 1024;
/// An API key or key pair.
pub const KEY_MAX: usize = 4 * 1024;
/// Resolvers in Settings.
pub const RESOLVERS_MAX: usize = 64;
/// Hosts or providers in one third-party decision.
pub const DECISIONS_MAX: usize = 100_000;
/// A passive source name (`securitytrails`) sent from the webview.
pub const SOURCE_ID_MAX: usize = 64;
/// Lines of subfinder output kept while a key is tested; the rest are dropped unread.
pub const KEYTEST_LINES_MAX: usize = 500;
/// One line of that output. A longer line is cut: a key test needs only the start of an error message.
pub const KEYTEST_LINE_MAX: usize = 4 * 1024;
/// A host name, with room for a port or a wildcard. DNS allows 253 characters.
pub const HOST_MAX: usize = 300;

/// `2 MB`, `512 KB`, `300 characters`.
fn show(n: usize, bytes: bool) -> String {
    if !bytes {
        return format!("{n} characters");
    }
    const MB: usize = 1024 * 1024;
    if n >= MB {
        let tenths = n * 10 / MB;
        if tenths.is_multiple_of(10) { format!("{} MB", tenths / 10) } else { format!("{}.{} MB", tenths / 10, tenths % 10) }
    } else if n >= 1024 {
        format!("{} KB", n.div_ceil(1024))
    } else {
        format!("{n} bytes")
    }
}

fn too_large(what: &str, size: usize, max: usize, bytes: bool, advice: &str) -> AppError {
    AppError::new(ErrorCode::TooLarge, format!("{what} is {}, and the limit is {}. {advice}", show(size, bytes), show(max, bytes)))
}

/// Text of at most `max` bytes (the size on disk and over IPC).
pub fn text_bytes(what: &str, s: &str, max: usize, advice: &str) -> AppResult<()> {
    if s.len() > max { Err(too_large(what, s.len(), max, true, advice)) } else { Ok(()) }
}

/// A short field of at most `max` characters.
pub fn text_chars(what: &str, s: &str, max: usize) -> AppResult<()> {
    // `len` is at least the character count, so the cheap check rules most values out first.
    if s.len() <= max || s.chars().count() <= max {
        return Ok(());
    }
    Err(too_large(what, s.chars().count(), max, false, "Shorten it."))
}

/// The two scope boxes together, or one pasted list.
pub fn scope_text(in_text: &str, out_text: &str) -> AppResult<()> {
    let total = in_text.len() + out_text.len();
    if total > SCOPE_TEXT_MAX {
        return Err(too_large("The scope text", total, SCOPE_TEXT_MAX, true, "Add the rules in several smaller pastes, or remove lines you do not need."));
    }
    Ok(())
}

/// A list that can have at most `max` items.
pub fn count(what: &str, n: usize, max: usize) -> AppResult<()> {
    if n > max {
        return Err(AppError::new(ErrorCode::TooLarge, format!("{what} has {n} items, and the limit is {max}. Send fewer at a time.")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_plainly() {
        assert_eq!(show(2 * 1024 * 1024, true), "2 MB");
        assert_eq!(show(2 * 1024 * 1024 + 300_000, true), "2.2 MB");
        assert_eq!(show(1500, true), "2 KB");
        assert_eq!(show(900, true), "900 bytes");
        assert_eq!(show(500, false), "500 characters");
    }

    #[test]
    fn scope_text_over_the_limit_names_the_limit() {
        assert!(scope_text(&"a".repeat(SCOPE_TEXT_MAX), "").is_ok());
        let e = scope_text(&"a".repeat(SCOPE_TEXT_MAX), "b").unwrap_err();
        assert_eq!(e.code, ErrorCode::TooLarge);
        assert!(e.message.contains("limit is 2 MB"), "{}", e.message);
        // The two boxes count together.
        assert!(scope_text(&"a".repeat(SCOPE_TEXT_MAX / 2 + 1), &"b".repeat(SCOPE_TEXT_MAX / 2 + 1)).is_err());
    }

    #[test]
    fn short_fields_count_characters_not_bytes() {
        assert!(text_chars("The name", &"é".repeat(100), 100).is_ok());
        let e = text_chars("The notes", &"é".repeat(101), 100).unwrap_err();
        assert!(e.message.contains("101 characters") && e.message.contains("limit is 100 characters"), "{}", e.message);
    }

    #[test]
    fn lists_are_counted() {
        assert!(count("Hosts", 3, 3).is_ok());
        assert!(count("Hosts", 4, 3).unwrap_err().message.contains("limit is 3"));
    }
}
