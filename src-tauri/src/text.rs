//! Making values from the network safe to write as one line of text.

/// A break that some reader treats as the end of a line: CR, LF, NEL, and the Unicode line and
/// paragraph separators.
pub fn is_line_break(c: char) -> bool {
    matches!(c, '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// One value on one line: every line break becomes a space and every other C0 or C1 control
/// character is dropped (a page title or header can hold any of them). A tab is kept as a space.
pub fn one_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_cr = false;
    for c in s.chars() {
        // CR LF is one break, not two.
        if c == '\n' && prev_cr {
            prev_cr = false;
            continue;
        }
        prev_cr = c == '\r';
        if is_line_break(c) || c == '\t' {
            out.push(' ');
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::one_line;

    #[test]
    fn breaks_become_spaces_and_controls_are_dropped() {
        assert_eq!(one_line("a\r\nb\nc\rd\u{85}e\u{2028}f\u{2029}g\th"), "a b c d e f g h");
        assert_eq!(one_line("x\u{0}y\u{7}z\u{1b}[31m\u{9b}w\u{7f}"), "xyz[31mw");
        assert_eq!(one_line("plain Ünïcode ✓"), "plain Ünïcode ✓");
    }
}
