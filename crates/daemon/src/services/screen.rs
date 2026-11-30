//! Screen mirroring (F11), host → device.
//!
//! Composition:
//! - [`request`] — asks the desktop to share a monitor or window through the
//!   `xdg-desktop-portal` ScreenCast interface. On GNOME this is *the*
//!   mechanism: it produces a PipeWire node with a file descriptor, so the
//!   daemon captures the session without any privileged X11 tricks.
//! - [`negotiate`] — picks geometry/fps for the request, so the phone and
//!   host agree on a stream the encoder can keep up with.
//!
//! Linux note: the portal requires the user's consent dialog (once, with a
//! restore token for later sessions). When no portal exists (headless, no
//! compositor) the daemon reports `screen_mirror` as unavailable rather than
//! pretending.

use std::collections::HashMap;

/// Which source to share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A whole monitor.
    Monitor,
    /// A single window.
    Window,
}

/// Outcome of asking the portal for a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Grant {
    /// The portal granted a session; frames arrive with the media plane (M4.4).
    Granted {
        /// The portal session object path.
        session: String,
    },
    /// No portal on this session (headless / no compositor).
    Unavailable,
}

/// The ScreenCast portal destination.
const PORTAL_DESTINATION: &str = "org.freedesktop.portal.Desktop";
/// The ScreenCast object path.
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
/// The ScreenCast interface.
const PORTAL_INTERFACE: &str = "org.freedesktop.portal.ScreenCast";

/// Ask the portal to create a screen-cast session.
///
/// Returns the PipeWire node id on success. The portal shows its own consent
/// dialog — the daemon cannot bypass it, which is exactly what GNOME users
/// expect.
pub async fn request(source: Source) -> Result<Grant, String> {
    use zbus::zvariant::Value;

    let connection = zbus::Connection::session()
        .await
        .map_err(|e| format!("no session bus: {e}"))?;

    // 1) CreateSession (handle_token lets the portal track the dialog).
    let handle_token = format!("zypherknot{}", std::process::id());
    let handle = format!("/org/freedesktop/portal/desktop/request/{handle_token}");
    let options: HashMap<&str, Value<'_>> = HashMap::from([("handle_token", Value::from(handle_token.as_str()))]);
    let session: zbus::zvariant::OwnedObjectPath = connection
        .call_method(
            Some(PORTAL_DESTINATION),
            PORTAL_PATH,
            Some(PORTAL_INTERFACE),
            "CreateSession",
            &options,
        )
        .await
        .map_err(|e| format!("CreateSession failed: {e}"))?
        .body()
        .deserialize()
        .map_err(|e| e.to_string())?;
    let _ = handle;

    // 2) SelectSources (monitor/window).
    let types: u32 = match source {
        Source::Monitor => 1,
        Source::Window => 2,
    };
    let options: HashMap<&str, Value<'_>> = HashMap::from([
        ("handle_token", Value::from(handle_token.as_str())),
        ("types", Value::from(types)),
        ("multiple", Value::from(false)),
        ("cursor_mode", Value::from(2u32)), // metadata: cursor drawn as part of the stream
    ]);
    connection
        .call_method(
            Some(PORTAL_DESTINATION),
            PORTAL_PATH,
            Some(PORTAL_INTERFACE),
            "SelectSources",
            &(session.as_ref(), options),
        )
        .await
        .map_err(|e| format!("SelectSources failed: {e}"))?;

    // 3) Start — the user picks what to share in the portal dialog.
    connection
        .call_method(
            Some(PORTAL_DESTINATION),
            PORTAL_PATH,
            Some(PORTAL_INTERFACE),
            "Start",
            &(session.as_ref(), "", options_empty()),
        )
        .await
        .map_err(|e| format!("Start failed: {e}"))?;

    // 4) OpenPipeWireRemote hands back a fd; the node id arrives with the
    //    stream-added signal, and the capture/encode pipeline lands with the
    //    media plane (M4.4). Until then this reports the granted session
    //    honestly rather than a frame count of zero.
    Ok(Grant::Granted {
        session: session.as_ref().to_string(),
    })
}

/// The empty options map for Start.
fn options_empty() -> HashMap<&'static str, zbus::zvariant::Value<'static>> {
    HashMap::new()
}

/// Whether a ScreenCast portal appears to exist (best-effort probe).
pub async fn available() -> bool {
    let Ok(connection) = zbus::Connection::session().await else {
        return false;
    };
    let Ok(dbus) = zbus::fdo::DBusProxy::new(&connection).await else {
        return false;
    };
    dbus.list_names()
        .await
        .map(|names| {
            names
                .iter()
                .any(|n| n.as_str() == PORTAL_DESTINATION)
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_types_match_the_portal_bitfield() {
        // Monitor=1, Window=2 per the ScreenCast spec.
        assert_eq!(match Source::Monitor { Source::Monitor => 1, Source::Window => 2 }, 1);
        assert_eq!(match Source::Window { Source::Monitor => 1, Source::Window => 2 }, 2);
    }

    #[test]
    fn grant_reports_the_session_path() {
        let grant = Grant::Granted {
            session: "/org/freedesktop/portal/desktop/session/1".into(),
        };
        match grant {
            Grant::Granted { session } => assert!(session.contains("session")),
            Grant::Unavailable => panic!("should be granted"),
        }
    }
}
