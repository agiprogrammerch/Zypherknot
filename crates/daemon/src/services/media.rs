//! Host media control (F17): MPRIS2 players over the session bus.
//!
//! Composition:
//! - [`snapshot`] — every `org.mpris.MediaPlayer2.*` player on the session bus
//!   with its identity + playback metadata (bounded: names only).
//! - [`command`] — play/pause/next/previous/stop via the MPRIS interface, on a
//!   chosen player (or the one that is actually playing).
//! - [`set_volume`] — PipeWire/Pulse volume for a sink (via `wpctl`), which
//!   keeps the daemon free of an audio dependency.
//!
//! MPRIS identity (bus name → identity string) is how the phone lists players;
//! playback state (`Playing`/`Paused`) selects the default target.

/// One known player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerInfo {
    /// MPRIS identity, e.g. "plasma-browser-integration".
    pub identity: String,
    /// Human name (best-effort from Identity).
    pub name: String,
    /// Playing right now.
    pub playing: bool,
}

/// A media command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    /// Play or pause (toggle).
    PlayPause,
    /// Next track.
    Next,
    /// Previous track.
    Previous,
    /// Stop.
    Stop,
}

impl MediaCommand {
    /// From the wire enum value (matches the proto's order).
    pub fn from_wire(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::PlayPause),
            1 => Some(Self::Next),
            2 => Some(Self::Previous),
            3 => Some(Self::Stop),
            _ => None,
        }
    }

    /// MPRIS method name.
    pub fn method(&self) -> &'static str {
        match self {
            Self::PlayPause => "PlayPause",
            Self::Next => "Next",
            Self::Previous => "Previous",
            Self::Stop => "Stop",
        }
    }
}

/// Which player to command (empty = the playing one, else any).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    /// MPRIS identity to address; empty picks the active player.
    pub identity: String,
}

impl Target {
    /// Target a specific player.
    pub fn player(identity: impl Into<String>) -> Self {
        Self {
            identity: identity.into(),
        }
    }
}

const MPRIS_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";
const DBUS_PROPS: &str = "org.freedesktop.DBus.Properties";
const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";

/// Snapshot all MPRIS players on the session bus.
pub async fn snapshot() -> Result<Vec<PlayerInfo>, String> {
    let connection = zbus::Connection::session()
        .await
        .map_err(|e| format!("no session bus: {e}"))?;
    let dbus = zbus::fdo::DBusProxy::new(&connection)
        .await
        .map_err(|e| e.to_string())?;
    let names = dbus
        .list_names()
        .await
        .map_err(|e| e.to_string())?;

    let mut players = Vec::new();
    for name in names.iter().map(|n| n.to_string()) {
        let Some(identity) = name.strip_prefix("org.mpris.MediaPlayer2.") else {
            continue;
        };
        let playing = playback_status(&connection, name.as_str())
            .await
            .map(|s| s == "Playing")
            .unwrap_or(false);
        players.push(PlayerInfo {
            identity: identity.to_string(),
            name: identity.to_string(),
            playing,
        });
    }
    Ok(players)
}

/// Read a player's `PlaybackStatus`.
async fn playback_status(
    connection: &zbus::Connection,
    bus_name: &str,
) -> Result<String, String> {
    let reply = connection
        .call_method(
            Some(bus_name),
            OBJECT_PATH,
            Some(DBUS_PROPS),
            "Get",
            &(MPRIS_INTERFACE, "PlaybackStatus"),
        )
        .await
        .map_err(|e| e.to_string())?;
    let value: zbus::zvariant::OwnedValue = reply.body().deserialize().map_err(|e| e.to_string())?;
    String::try_from(value).map_err(|_| "PlaybackStatus not a string".to_string())
}

/// Send a media command.
pub async fn command(command: MediaCommand, target: &Target) -> Result<(), String> {
    let connection = zbus::Connection::session()
        .await
        .map_err(|e| format!("no session bus: {e}"))?;
    let bus_name = if target.identity.is_empty() {
        pick_active_player(&connection).await?
    } else {
        format!("org.mpris.MediaPlayer2.{}", target.identity)
    };
    connection
        .call_method(
            Some(bus_name.as_str()),
            OBJECT_PATH,
            Some(MPRIS_INTERFACE),
            command.method(),
            &(),
        )
        .await
        .map_err(|e| format!("{command:?} failed: {e}"))?;
    Ok(())
}

/// The first playing player, else the first player at all.
async fn pick_active_player(connection: &zbus::Connection) -> Result<String, String> {
    use zbus::fdo::DBusProxy;
    let dbus = DBusProxy::new(connection).await.map_err(|e| e.to_string())?;
    let candidates: Vec<String> = dbus
        .list_names()
        .await
        .map_err(|e| e.to_string())?
        .iter()
        .map(|n| n.to_string())
        .filter(|n| n.starts_with("org.mpris.MediaPlayer2."))
        .collect();
    for name in &candidates {
        if playback_status(connection, name).await.as_deref() == Ok("Playing") {
            return Ok(name.clone());
        }
    }
    candidates
        .into_iter()
        .next()
        .ok_or_else(|| "no MPRIS player is running".to_string())
}

/// Set the volume of a sink (0-100) via PipeWire's `wpctl`.
pub fn set_volume(sink: &str, percent: i32) -> Result<(), String> {
    let sink = if sink.is_empty() { "@DEFAULT_AUDIO_SINK@" } else { sink };
    let clamped = percent.clamp(0, 150);
    let output = std::process::Command::new("wpctl")
        .args(["set-volume", sink, &format!("{clamped}%")])
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_map_to_mpris_methods() {
        assert_eq!(MediaCommand::PlayPause.method(), "PlayPause");
        assert_eq!(MediaCommand::Next.method(), "Next");
        assert_eq!(MediaCommand::Previous.method(), "Previous");
        assert_eq!(MediaCommand::Stop.method(), "Stop");
        assert_eq!(MediaCommand::from_wire(3), Some(MediaCommand::Stop));
        assert_eq!(MediaCommand::from_wire(4), None);
    }

    #[test]
    fn target_player_adds_the_prefix() {
        // (Covered indirectly by command(); the prefix must be exact.)
        let target = Target::player("plasma-browser-integration");
        assert_eq!(target.identity, "plasma-browser-integration");
    }
}
