//! Application CSS: the Zypherknot design language.
//!
//! Visual language (matches the Android client so both platforms read as one
//! product): soft warm-to-mint gradient canvas, near-white rounded cards with
//! soft shadows, a single teal accent, and pill-shaped action tiles.

/// The stylesheet, applied at startup (see `main.rs`).
pub const CSS: &str = r#"
/* ---- Canvas: soft gradient instead of the default flat surface ---------- */
window, window.background, .zk-background,
headerbar, headerbar.deck, .zk-canvas {
  background-image: linear-gradient(135deg,
      #FBE3CE 0%, #F6E4DB 30%, #E3F1EC 68%, #D2EFE6 100%);
  background-color: #F6E4DB;
  background-repeat: no-repeat;
  background-size: cover;
}

/* ---- Cards -------------------------------------------------------------- */
.card {
  background-color: rgba(255, 255, 255, 0.94);
  border-radius: 24px;
  padding: 18px;
  box-shadow: 0 8px 24px rgba(31, 41, 55, 0.08);
  border: 1px solid rgba(255, 255, 255, 0.7);
}
.card-title {
  font-size: 15pt;
  font-weight: 700;
  color: #1F2937;
}
.card-subtitle {
  font-size: 9pt;
  color: #4B5563;
}
.section-title {
  font-size: 17pt;
  font-weight: 700;
  color: #1F2937;
}
.dim-label {
  color: #4B5563;
  font-size: 9pt;
}

/* ---- Accent ------------------------------------------------------------- */
.accent { color: #0E9F8A; }
.accent-bg {
  background-image: linear-gradient(180deg, #12B39A 0%, #0E9F8A 100%);
  color: #FFFFFF;
  border-radius: 999px;
  font-weight: 700;
  padding: 10px 18px;
}
.accent-bg:hover { background-image: linear-gradient(180deg, #14C9AB 0%, #10AE97 100%); }

/* Device status dots */
.status-dot-on  { color: #10B981; font-size: 12pt; }
.status-dot-off { color: #9CA3AF; font-size: 12pt; }

/* ---- Action tiles (Files page / smart buttons) -------------------------- */
.action-tile {
  background-color: rgba(255, 255, 255, 0.9);
  border-radius: 18px;
  padding: 14px 12px;
  box-shadow: 0 4px 14px rgba(31, 41, 55, 0.06);
  border: 1px solid rgba(255, 255, 255, 0.6);
  min-width: 130px;
  min-height: 96px;
}
.action-tile:hover {
  background-color: #FFFFFF;
  box-shadow: 0 8px 22px rgba(31, 41, 55, 0.12);
}
.action-tile-icon {
  font-size: 22pt;
  color: #0E9F8A;
}
.action-tile-label { font-size: 10pt; font-weight: 600; color: #374151; }

/* ---- Smart-button row --------------------------------------------------- */
.smart-button {
  background-color: rgba(255, 255, 255, 0.92);
  border-radius: 12px;
  padding: 6px 14px;
  box-shadow: 0 2px 8px rgba(31, 41, 55, 0.08);
  font-size: 9pt;
  font-weight: 600;
  color: #374151;
}
.smart-button:hover { background-color: #FFFFFF; }

/* ---- Media player ------------------------------------------------------- */
.progress-track {
  background-color: rgba(31, 41, 55, 0.12);
  border-radius: 999px;
  min-height: 6px;
}
.progress-fill {
  background-image: linear-gradient(90deg, #12B39A 0%, #0E9F8A 100%);
  border-radius: 999px;
  min-height: 6px;
}
.media-button {
  background: none;
  border-radius: 999px;
  font-size: 14pt;
  color: #374151;
  padding: 8px;
}
.media-button:hover { background-color: rgba(14, 159, 138, 0.12); }

/* ---- Brand mark --------------------------------------------------------- */
.brand-mark {
  margin-right: 2px;
}

/* ---- Sidebar rail ------------------------------------------------------- */
.zk-sidebar {
  background-color: rgba(255, 255, 255, 0.92);
  border-radius: 20px;
  margin: 12px;
  padding: 8px;
}
.zk-sidebar row {
  border-radius: 14px;
  padding: 10px;
  margin: 2px;
  color: #374151;
}
.zk-sidebar row:hover {
  background-color: rgba(31, 41, 55, 0.06);
}
.zk-sidebar row:selected {
  background-color: rgba(14, 159, 138, 0.22);
  color: #0B7F6E;
}

/* ---- Pairing QR -------------------------------------------------------- */
.qr-frame {
  margin-top: 6px;
  margin-bottom: 6px;
  border-radius: 14px;
  background-color: #FFFFFF;
}
/* The second network's QR: same code, smaller, white plate to keep it scannable. */
.qr-small {
  border-radius: 10px;
  background-color: #FFFFFF;
  padding: 4px;
}
.pair-code {
  font-size: 26pt;
  font-weight: 800;
  color: #1F2937;
  letter-spacing: 8pt;
}
.pair-uri {
  font-family: monospace;
  font-size: 8pt;
  color: #374151;
}

/* ---- Header icons ------------------------------------------------------- */
/* Adwaita renders flat icon buttons very faintly on a light canvas; spell out
   the ink so the controls are as visible as their tooltips. */
.header-icon {
  color: #374151;
  padding: 6px;
}
.header-icon:hover {
  color: #111827;
  background-color: rgba(14, 159, 138, 0.12);
}

/* ---- Header badges ----------------------------------------------------- */
.pill-button {
  background: none;
  border-radius: 999px;
  padding: 6px 12px;
  box-shadow: none;
}
.pill-button:hover { background-color: rgba(14, 159, 138, 0.10); }
.pill-on  { color: #0B8A63; font-weight: 700; font-size: 9pt; }
.pill-off { color: #4B5563; font-weight: 700; font-size: 9pt; }

/* ---- Scrolling content pages ------------------------------------------- */
.zk-page {
  margin: 12px;
}
"#;

/// Install the stylesheet on the default display. Safe to call once at startup.
pub fn apply() {
    let provider = gtk::CssProvider::new();
    provider.load_from_data(CSS);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}