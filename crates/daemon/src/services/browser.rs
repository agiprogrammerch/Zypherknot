//! Browser handoff, host side (F4).
//!
//! Receiving: a paired device hands us a page (`BrowserHandoff`) and the host
//! opens it via `xdg-open` — the freedesktop standard, so it works across
//! GNOME/KDE/XFCE without knowing which browser is installed.
//!
//! Sending (host -> device): the URL (and scroll position, when available)
//! travels in the same message; capturing it on the host side needs a browser
//! extension or the X11 clipboard route, which lands with the Android feature
//! work — the protocol half is already here.

use std::process::{Command, Stdio};

/// Open a URL with the desktop's preferred handler (best effort).
pub fn open_on_desktop(url: &str) {
    if !is_supported_url(url) {
        eprintln!("zkd: browser handoff refused: unsupported url scheme");
        return;
    }
    let spawned = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match spawned {
        Ok(_) => eprintln!("zkd: browser handoff opened {url}"),
        Err(e) => eprintln!("zkd: browser handoff failed (xdg-open missing?): {e}"),
    }
}

/// Only forward http(s) — never file://, javascript: or other local schemes
/// arriving from the LAN.
pub fn is_supported_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_urls_open() {
        assert!(is_supported_url("https://example.com/x?y=1"));
        assert!(is_supported_url("http://10.0.0.2:8080"));
        // A LAN peer must not be able to make the desktop open local files.
        assert!(!is_supported_url("file:///etc/passwd"));
        assert!(!is_supported_url("javascript:alert(1)"));
        assert!(!is_supported_url("xdg-open --help"));
        assert!(!is_supported_url(""));
    }
}
