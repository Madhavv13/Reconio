//! Small checks on addresses that more than one module needs.

/// An address that may be opened in the browser: `http://` or `https://`, a host after it, and
/// no spaces or control characters. Nothing else reaches the system opener.
pub fn is_http_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty() && !r.starts_with('/')) && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}
