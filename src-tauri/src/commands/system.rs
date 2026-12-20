//! Two small commands about the machine and the process: the OS accessibility settings that the
//! webview cannot read (NFR-A4), and the start-up timing probe (NFR-P1).

use serde::Serialize;
use std::sync::OnceLock;
use std::time::Instant;
use ts_rs::TS;

static STARTED: OnceLock<Instant> = OnceLock::new();

/// Called first thing in `run`: the moment start-up time is counted from.
pub fn mark_start() {
    let _ = STARTED.set(Instant::now());
}

/// What the OS asks apps to tone down. WebView2 and WKWebView do not report reduced transparency
/// through CSS, so the core reads it (the webview does read reduced motion itself).
#[derive(Debug, Clone, Copy, Default, Serialize, TS)]
#[ts(export)]
pub struct SystemPrefs {
    pub reduce_transparency: bool,
}

#[tauri::command]
pub fn system_prefs() -> SystemPrefs {
    SystemPrefs { reduce_transparency: reduce_transparency() }
}

#[cfg(windows)]
fn reduce_transparency() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    // Settings > Personalization > Colors > Transparency effects: EnableTransparency = 0 when off.
    let key: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0".encode_utf16().collect();
    let name: Vec<u16> = "EnableTransparency\0".encode_utf16().collect();
    let mut data: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: both names are NUL-terminated, and `data` and `size` are live locals of the size given.
    let rc = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut data as *mut u32).cast(), &mut size)
    };
    // No value (rc != 0) means the default: transparency on.
    rc == 0 && data == 0
}

#[cfg(target_os = "macos")]
fn reduce_transparency() -> bool {
    // System Settings > Accessibility > Display > Reduce transparency.
    std::process::Command::new("/usr/bin/defaults")
        .args(["read", "com.apple.universalaccess", "reduceTransparency"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "1")
        .unwrap_or(false)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn reduce_transparency() -> bool {
    // No desktop on Linux has a system-wide setting for this; the CSS media query covers browsers that report one.
    false
}

/// NFR-P1: the window calls this once its first screen is interactive. The time since `run` began
/// goes to the file named by RECONIO_STARTUP_LOG, if that variable is set (see docs/PERF.md).
#[tauri::command]
pub fn app_ready() {
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_err() {
        return;
    }
    let Some(started) = STARTED.get() else { return };
    let ms = started.elapsed().as_millis();
    if let Some(path) = std::env::var_os("RECONIO_STARTUP_LOG") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{ms}");
        }
    }
}
