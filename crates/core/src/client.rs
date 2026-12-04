//! Local-socket client for the `zypherknot` CLI.
//!
//! Deliberately blocking `std::net::UnixStream`: the CLI starts thousands of
//! times in its life, and pulling in an async runtime for one request/response
//! would burn RAM and startup time for nothing (docs/MEMORY_BUDGET.md).
//! The line protocol is one JSON object per line (see
//! crates/daemon/src/services/localapi.rs).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// Read timeout for a single request/response.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Client failures (no external error crates — budget).
#[derive(Debug)]
pub enum ClientError {
    /// The daemon's socket is missing: `zkd` isn't running.
    NotRunning(PathBuf),
    /// Socket exists but connect/read failed.
    Io(std::io::Error),
    /// Daemon answered with `{"ok": false, ...}`.
    Rejected(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRunning(path) => write!(
                f,
                "zkd is not running (no socket at {}).\n  Start it with: systemctl --user start zypherknotd\n  Or run it directly: zkd",
                path.display()
            ),
            Self::Io(e) => write!(f, "cannot talk to zkd: {e}"),
            Self::Rejected(msg) => write!(f, "zkd rejected the request: {msg}"),
        }
    }
}

impl std::error::Error for ClientError {}

/// Daemon socket path (`$XDG_STATE_HOME/zypherknot/zypherknot.sock`).
///
/// Overridable with `ZYPHERKNOT_SOCKET` (preferred) or the historical
/// misspelling `ZYPCHERKNOT_SOCKET`, which stays accepted for compatibility.
pub fn socket_path() -> PathBuf {
    // The correctly spelled variable wins; the historical misspelling is
    // still honoured as a fallback so existing wrappers and tests keep
    // working. See AGENTS.md: the typo is compatibility, never new API.
    for name in ["ZYPHERKNOT_SOCKET", "ZYPCHERKNOT_SOCKET"] {
        if let Some(explicit) = std::env::var_os(name) {
            if !explicit.is_empty() {
                return PathBuf::from(explicit);
            }
        }
    }
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            home.join(".local").join("state")
        });
    base.join("zypherknot").join("zypherknot.sock")
}

/// Send one request, return the response value.
pub fn call(request: &serde_json::Value) -> Result<serde_json::Value, ClientError> {
    let path = socket_path();
    if !path.exists() {
        return Err(ClientError::NotRunning(path));
    }
    let stream = UnixStream::connect(&path).map_err(ClientError::Io)?;
    stream
        .set_read_timeout(Some(TIMEOUT))
        .map_err(ClientError::Io)?;
    stream
        .set_write_timeout(Some(TIMEOUT))
        .map_err(ClientError::Io)?;

    {
        let mut writer = &stream;
        writer
            .write_all(request.to_string().as_bytes())
            .and_then(|_| writer.write_all(b"\n"))
            .and_then(|_| writer.flush())
            .map_err(ClientError::Io)?;
    }

    let mut reader = BufReader::new(&stream);
    let mut hello = String::new();
    reader.read_line(&mut hello).map_err(ClientError::Io)?; // greeting
    let mut line = String::new();
    reader.read_line(&mut line).map_err(ClientError::Io)?;
    if line.trim().is_empty() {
        return Err(ClientError::Io(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "daemon closed without answering",
        )));
    }

    let response: serde_json::Value =
        serde_json::from_str(&line).map_err(|e| ClientError::Io(std::io::Error::other(e)))?;
    if response.get("ok") == Some(&serde_json::Value::Bool(false)) {
        let msg = response
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error")
            .to_string();
        return Err(ClientError::Rejected(msg));
    }
    Ok(response)
}


/// Serializes the env-var-dependent tests (process-global `ZYPCHERKNOT_SOCKET`).
#[cfg(test)]
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;

    /// A tiny fake daemon: greeting + echo of the request with ok=true.
    fn spawn_fake_daemon(dir: &std::path::Path) -> PathBuf {
        let path = dir.join("zypherknot.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(1) {
                let stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                reader.read_line(&mut line).unwrap();
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                let cmd = request.get("cmd").and_then(|v| v.as_str()).unwrap_or("?");
                let reply = serde_json::json!({"ok": true, "echo": cmd});
                let mut writer = stream;
                writer
                    .write_all(b"{\"ok\":true,\"hello\":\"zkd\"}\n")
                    .unwrap();
                writer.write_all(reply.to_string().as_bytes()).unwrap();
                writer.write_all(b"\n").unwrap();
            }
        });
        path
    }

    #[test]
    fn call_returns_daemon_answer() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let socket = spawn_fake_daemon(dir.path());
        std::env::set_var("ZYPCHERKNOT_SOCKET", &socket);

        let response = call(&serde_json::json!({"cmd": "status"})).unwrap();
        assert_eq!(response["echo"], "status");

        std::env::remove_var("ZYPCHERKNOT_SOCKET");
    }

    #[test]
    fn the_correctly_spelled_variable_wins_over_the_typo() {
        // Regression: the socket override used to be spelled with a stray "C",
        // so `ZYPHERKNOT_SOCKET` was silently ignored. Both are honoured, the
        // correct spelling takes precedence.
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("zypherknot.sock");
        let legacy = dir.path().join("legacy.sock");
        std::env::set_var("ZYPHERKNOT_SOCKET", &socket);
        std::env::set_var("ZYPCHERKNOT_SOCKET", &legacy);
        assert_eq!(socket_path(), socket, "the correct name must win");

        // With only the legacy name set, it still resolves.
        std::env::remove_var("ZYPHERKNOT_SOCKET");
        assert_eq!(socket_path(), legacy, "the legacy name stays accepted");

        std::env::remove_var("ZYPCHERKNOT_SOCKET");
    }

    #[test]
    fn call_reports_missing_daemon() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var(
            "ZYPCHERKNOT_SOCKET",
            dir.path().join("definitely-not-here.sock"),
        );
        let err = call(&serde_json::json!({"cmd": "status"})).unwrap_err();
        match &err {
            ClientError::NotRunning(path) => {
                let text = path.display().to_string();
                assert!(text.ends_with("definitely-not-here.sock"));
            }
            other => panic!("expected NotRunning, got {other:?}"),
        }
        let rendered = err.to_string();
        assert!(rendered.contains("systemctl --user start zypherknotd"));
        std::env::remove_var("ZYPCHERKNOT_SOCKET");
    }

    #[test]
    fn call_surfaces_daemon_rejection() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("reject.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(1) {
                let stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                // Read the request first, like the real daemon does.
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                reader.read_line(&mut line).unwrap();
                let mut writer = stream;
                writer.write_all(b"{\"ok\":true,\"hello\":\"zkd\"}\n").unwrap();
                writer
                    .write_all(b"{\"ok\":false,\"error\":\"no pending pairing\"}\n")
                    .unwrap();
            }
        });
        std::env::set_var("ZYPCHERKNOT_SOCKET", &socket);
        let err = call(&serde_json::json!({"cmd": "approve", "fp": "x"})).unwrap_err();
        assert!(matches!(err, ClientError::Rejected(ref m) if m == "no pending pairing"));
        let _ = err;
        std::env::remove_var("ZYPCHERKNOT_SOCKET");
    }
}
