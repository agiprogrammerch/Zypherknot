//! Foreground application detection (F7) + context rule packs (F6).
//!
//! Composition:
//! - [`detect`] — the foreground app: X11 `_NET_ACTIVE_WINDOW` plus
//!   `WM_CLASS`/`_NET_WM_NAME`, polled (Wayland has no equivalent API; the
//!   daemon reports `foreground_app` only where detection actually works).
//! - [`ContextRules`] — JSON rule packs mapping app ids to button sets
//!   (the phone renders them as its dynamic row).
//!
//! Linux note: this is X11/EWMH. On a Wayland host there is no generic
//! "active window" API, so the capability is simply not advertised — the
//! phone falls back to its static button set.

use std::collections::HashMap;

/// The foreground app, as the phone sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundApp {
    /// Best-effort app id (a `.desktop` id or the WM_CLASS instance).
    pub app_id: String,
    /// Window title (may be empty).
    pub title: String,
}

impl ForegroundApp {
    /// Unknown placeholder (no window / no data).
    pub fn unknown() -> Self {
        Self {
            app_id: String::new(),
            title: String::new(),
        }
    }

    /// True when we know something about the app.
    pub fn is_known(&self) -> bool {
        !self.app_id.is_empty()
    }
}

/// One button the phone should show for a given context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextButton {
    /// Stable id (the phone echoes it back as the action).
    pub id: String,
    /// Human label.
    pub label: String,
    /// Optional keycode to inject when tapped (Android keycode vocabulary).
    pub key: Option<i32>,
}

/// Rule packs: app id (or `*`) → button set.
#[derive(Debug, Clone, Default)]
pub struct ContextRules {
    packs: HashMap<String, Vec<ContextButton>>,
}

impl ContextRules {
    /// Load from JSON text (best-effort; malformed packs are skipped).
    ///
    /// Shape:
    /// ```json
    /// {"code": [{"id":"build","label":"Build","key":133}], "*": [{"id":"play","label":"Play"}]}
    /// ```
    pub fn from_json(text: &str) -> Self {
        let mut packs: HashMap<String, Vec<ContextButton>> = HashMap::new();
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
            if let Some(map) = value.as_object() {
                for (app, buttons) in map {
                    let mut list = Vec::new();
                    if let Some(items) = buttons.as_array() {
                        for item in items {
                            list.push(ContextButton {
                                id: item
                                    .get("id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("action")
                                    .to_string(),
                                label: item
                                    .get("label")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Action")
                                    .to_string(),
                                key: item
                                    .get("key")
                                    .and_then(|v| v.as_i64())
                                    .map(|k| k as i32),
                            });
                        }
                    }
                    if !list.is_empty() {
                        packs.insert(app.clone(), list);
                    }
                }
            }
        }
        Self { packs }
    }

    /// Built-in packs (IDEs, browsers, terminals, presentation apps).
    pub fn builtin() -> Self {
        let text = r#"{
          "code": [
            {"id":"build","label":"Build","key":133},
            {"id":"debug","label":"Debug","key":134},
            {"id":"terminal","label":"Terminal","key":192}
          ],
          "chrome": [
            {"id":"newtab","label":"New tab","key":84},
            {"id":"closetab","label":"Close tab","key":87},
            {"id":"nexttab","label":"Next tab","key":57}
          ],
          "libreoffice": [
            {"id":"start","label":"Start","key":125},
            {"id":"next","label":"Next","key":22},
            {"id":"prev","label":"Prev","key":21},
            {"id":"end","label":"End","key":111}
          ],
          "*": [
            {"id":"playpause","label":"Play/Pause","key":85},
            {"id":"volume","label":"Vol +","key":24}
          ]
        }"#;
        Self::from_json(text)
    }

    /// Buttons for an app id (falls back to `*`).
    pub fn buttons_for(&self, app_id: &str) -> Vec<ContextButton> {
        if let Some(list) = self.packs.get(app_id) {
            return list.clone();
        }
        self.packs.get("*").cloned().unwrap_or_default()
    }
}

/// Detect the foreground app (X11/EWMH poll).
pub fn detect() -> Option<ForegroundApp> {
    if std::env::var("DISPLAY").map(|d| d.is_empty()).unwrap_or(true) {
        return None;
    }
    let xlib = x11_dl::xlib::Xlib::open().ok()?;
    // SAFETY: the display handle is null-checked before use.
    unsafe {
        let display = (xlib.XOpenDisplay)(std::ptr::null());
        if display.is_null() {
            return None;
        }
        let root = (xlib.XDefaultRootWindow)(display);
        let active = get_window_property(&xlib, display, root, "_NET_ACTIVE_WINDOW")?;
        // WM_CLASS is "instance\0class\0" — the class matches .desktop ids.
        let app_id = get_window_text(&xlib, display, active, "WM_CLASS")
            .map(|raw| wm_class(raw))
            .unwrap_or_default();
        let title = get_window_text(&xlib, display, active, "_NET_WM_NAME").unwrap_or_default();
        (xlib.XCloseDisplay)(display);
        Some(ForegroundApp {
            app_id,
            title,
        })
    }
}

/// Read a window property that exists (returns None when absent).
unsafe fn get_window_property(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    window: x11_dl::xlib::Window,
    name: &str,
) -> Option<x11_dl::xlib::Window> {
    let atom = intern(xlib, display, name);
    if atom == 0 {
        return None;
    }
    let mut actual_type: x11_dl::xlib::Atom = 0;
    let mut actual_format: std::os::raw::c_int = 0;
    let mut nitems: std::os::raw::c_ulong = 0;
    let mut bytes_after: std::os::raw::c_ulong = 0;
    let mut data: *mut std::os::raw::c_uchar = std::ptr::null_mut();
    let rc = (xlib.XGetWindowProperty)(
        display,
        window,
        atom,
        0,
        1024,
        0,
        0,
        &mut actual_type,
        &mut actual_format,
        &mut nitems,
        &mut bytes_after,
        &mut data,
    );
    if rc != 0 || data.is_null() || nitems == 0 {
        if !data.is_null() {
            (xlib.XFree)(data as *mut _);
        }
        return None;
    }
    // The first 32-bit unit is the window id.
    let value = *(data as *const x11_dl::xlib::Window);
    (xlib.XFree)(data as *mut _);
    Some(value)
}

/// Read a text/string property.
unsafe fn get_window_text(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    window: x11_dl::xlib::Window,
    name: &str,
) -> Option<String> {
    let atom = intern(xlib, display, name);
    if atom == 0 {
        return None;
    }
    let mut actual_type: x11_dl::xlib::Atom = 0;
    let mut actual_format: std::os::raw::c_int = 0;
    let mut nitems: std::os::raw::c_ulong = 0;
    let mut bytes_after: std::os::raw::c_ulong = 0;
    let mut data: *mut std::os::raw::c_uchar = std::ptr::null_mut();
    let rc = (xlib.XGetWindowProperty)(
        display,
        window,
        atom,
        0,
        4096,
        0,
        0,
        &mut actual_type,
        &mut actual_format,
        &mut nitems,
        &mut bytes_after,
        &mut data,
    );
    if rc != 0 || data.is_null() || nitems == 0 {
        if !data.is_null() {
            (xlib.XFree)(data as *mut _);
        }
        return None;
    }
    let bytes = std::slice::from_raw_parts(data, nitems as usize);
    let text = String::from_utf8_lossy(bytes).trim_end_matches('\0').to_string();
    (xlib.XFree)(data as *mut _);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// WM_CLASS payload ("instance\0class") -> the class value, lowercased.
fn wm_class(raw: String) -> String {
    raw.split('\0')
        .filter(|part| !part.is_empty())
        .next_back()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Intern an atom (same helper style as the clipboard backend).
unsafe fn intern(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    name: &str,
) -> x11_dl::xlib::Atom {
    let mut buf = name.as_bytes().to_vec();
    buf.push(0);
    (xlib.XInternAtom)(display, buf.as_ptr() as *const std::os::raw::c_char, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_packs_cover_common_apps() {
        let rules = ContextRules::builtin();
        assert!(!rules.buttons_for("code").is_empty(), "VS Code pack");
        assert!(!rules.buttons_for("chrome").is_empty(), "Chrome pack");
        // Practical security: unlisted apps still get the wildcard row.
        assert!(!rules.buttons_for("some-random-app").is_empty(), "wildcard");
        // The presentation slide keys are wired for slide decks.
        let slides = rules.buttons_for("libreoffice");
        assert!(slides.iter().any(|b| b.key == Some(22)), "next slide key");
    }

    #[test]
    fn packs_parse_and_reject_junk() {
        let rules = ContextRules::from_json(r#"{"code":[{"id":"build","label":"Build","key":133}]}"#);
        assert_eq!(rules.buttons_for("code").len(), 1);
        assert_eq!(rules.buttons_for("code")[0].id, "build");
        assert_eq!(rules.buttons_for("code")[0].key, Some(133));

        // Junk does not panic and yields the wildcard-less empty set.
        let junk = ContextRules::from_json("{not json at all");
        assert!(junk.buttons_for("code").is_empty());
    }

    #[test]
    fn app_id_matching_is_exact() {
        let rules = ContextRules::builtin();
        // "Code" must not accidentally match "code".
        assert_eq!(rules.buttons_for("Code").len(), rules.packs.get("*").map(|v| v.len()).unwrap_or(0));
    }

    #[test]
    fn detect_returns_none_without_a_display() {
        // Deterministic on any machine: either a real window or an honest None.
        if std::env::var("DISPLAY").map(|d| d.is_empty()).unwrap_or(true) {
            assert!(detect().is_none());
        }
    }

    #[test]
    fn unknown_foreground_is_not_known() {
        let app = ForegroundApp::unknown();
        assert!(!app.is_known());
    }
}