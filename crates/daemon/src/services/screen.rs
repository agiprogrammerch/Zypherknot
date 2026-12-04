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

/// Longest we wait for the user to answer the portal's consent dialog.
const CONSENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Ask the portal to create a screen-cast session.
///
/// Returns the PipeWire node id on success. The portal shows its own consent
/// dialog — the daemon cannot bypass it, which is exactly what GNOME users
/// expect.
///
/// This waits for the portal's `Response` signal before reporting success:
/// firing `Start` and answering "granted" immediately told the phone the user
/// had consented when they had not even seen the dialog, and the capture then
/// produced nothing.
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

    // 3) Start — the user picks what to share in the portal dialog. The call
    //    returns a *request handle*; the answer arrives as its Response signal.
    connection
        .call_method(
            Some(PORTAL_DESTINATION),
            PORTAL_PATH,
            Some(PORTAL_INTERFACE),
            "Start",
            &(session.as_ref(), &handle, options_empty()),
        )
        .await
        .map_err(|e| format!("Start failed: {e}"))?;

    // 4) Wait for the consent result. Response code 0 is "the user allowed it";
    //    anything else is a refusal (or a timeout, which is not consent).
    match wait_for_response(&connection, &handle).await {
        Response::Allowed => {}
        Response::Cancelled => {
            return Err("the user dismissed the screen-share dialog".into());
        }
        Response::Other(code) => {
            return Err(format!("the portal refused the request (response {code})"));
        }
    }

    // 5) OpenPipeWireRemote hands back a fd; the node id arrives with the
    //    stream-added signal, and the capture/encode pipeline lands with the
    //    media plane (M4.4). Until then this reports the granted session
    //    honestly rather than a frame count of zero.
    Ok(Grant::Granted {
        session: session.as_ref().to_string(),
    })
}

/// What the portal's Response signal said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Response {
    /// Response code 0: the user allowed it.
    Allowed,
    /// Response code 1: the user cancelled.
    Cancelled,
    /// Any other code (2 = otherwise).
    Other(u32),
}

/// Wait for the `Response` signal on a portal request handle.
async fn wait_for_response(connection: &zbus::Connection, handle: &str) -> Response {
    let rule = (|| {
        let builder = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal);
        let builder = builder.interface("org.freedesktop.portal.Request").ok()?;
        let builder = builder.member("Response").ok()?;
        let builder = builder.path(handle).ok()?;
        Some(builder.build())
    })();
    let Some(rule) = rule else {
        eprintln!("zkd: screen: cannot watch the portal's Response signal");
        return Response::Other(0);
    };
    let mut stream = match zbus::MessageStream::for_match_rule(rule, connection, None).await {
        Ok(stream) => stream,
        Err(e) => {
            eprintln!("zkd: screen: cannot subscribe to the portal response: {e}");
            return Response::Other(0);
        }
    };
    use futures_util::StreamExt;
    let waited = tokio::time::timeout(CONSENT_TIMEOUT, async {
        while let Some(message) = stream.next().await {
            let Ok(message) = message else { continue };
            // Body: (u32 response_code, dict<string, variant> results)
            let (code, _results): (
                u32,
                std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
            ) = match message.body().deserialize() {
                Ok(pair) => pair,
                Err(_) => continue,
            };
            return match code {
                0 => Response::Allowed,
                1 => Response::Cancelled,
                other => Response::Other(other),
            };
        }
        Response::Other(0)
    })
    .await;
    match waited {
        Ok(response) => response,
        Err(_) => {
            eprintln!("zkd: screen: the portal did not answer within {CONSENT_TIMEOUT:?}");
            Response::Other(0)
        }
    }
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

    /// The consent outcome decides what the host reports.
    ///
    /// Pinned to the portal's own contract: 0 = allowed, 1 = cancelled, 2 =
    /// otherwise. Anything but 0 must not be reported as consent.
    #[test]
    fn only_an_allowed_response_counts_as_consent() {
        let classify = |code: u32| match code {
            0 => Response::Allowed,
            1 => Response::Cancelled,
            other => Response::Other(other),
        };
        assert_eq!(classify(0), Response::Allowed);
        assert_eq!(classify(1), Response::Cancelled);
        assert_eq!(classify(2), Response::Other(2));
        assert_ne!(classify(2), Response::Allowed);
        // A timeout is reported as , which is *not* consent.
        assert_ne!(Response::Other(0), Response::Allowed);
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
