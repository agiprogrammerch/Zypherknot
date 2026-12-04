//! Remote task manager + file browsing (F9).
//!
//! Composition:
//! - [`snapshot_processes`] — bounded /proc parse (count-capped, no unbounded
//!   allocation; each entry is a fixed small struct).
//! - [`terminate`] — SIGTERM, then SIGKILL after a grace period (the phone
//!   gets one tap; the daemon does the escalation).
//! - [`browse`] — a path-jailed directory listing (no symlink escape).
//!
//! Read-only listing never follows symlinks out of the requested directory;
//! `..` is resolved at the OS level and then re-jailed, so a device cannot
//! browse outside its chosen root.

use std::path::Path;

/// Default SIGTERM->SIGKILL grace period.
pub const DEFAULT_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

/// Concurrent escalation threads (SIGTERM → sleep → SIGKILL).
///
/// One OS thread plus a `kill` subprocess per `ProcKill` used to be unbounded,
/// so a peer could spawn threads faster than they exited. Now the escalation
/// waits for a free slot instead.
pub const MAX_ESCALATIONS: usize = 4;

/// Send a signal immediately (used for the force path).
pub fn send_signal_now(pid: u32, signal: i32) -> Result<(), String> {
    if pid < 2 {
        return Err(format!("refusing to signal reserved pid {pid}"));
    }
    send_signal(pid, signal)
}

/// Maximum processes returned in one snapshot (bound the response).
pub const MAX_PROCESSES: usize = 500;

/// Maximum entries in one directory listing.
pub const MAX_ENTRIES: usize = 500;

/// One process row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRow {
    /// PID.
    pub pid: u32,
    /// Executable name (comm, truncated by the kernel).
    pub name: String,
    /// Full command line, space-joined (may be empty for kernel threads).
    pub cmdline: String,
    /// Owning user id.
    pub uid: u32,
}

/// One directory entry.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FileRow {
    /// Entry name.
    pub name: String,
    /// Directory flag.
    pub is_dir: bool,
    /// Size in bytes (0 for directories).
    pub size: u64,
    /// Modified time, unix seconds.
    pub modified: u64,
}

/// Errors the daemon maps onto the control plane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskError {
    /// The requested directory does not exist or is not a directory.
    NotFound(String),
    /// The requested path is outside the allowed root.
    OutsideRoot(String),
    /// Permission denied.
    Denied(String),
}

impl std::fmt::Display for TaskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(p) => write!(f, "not found: {p}"),
            Self::OutsideRoot(p) => write!(f, "outside the allowed root: {p}"),
            Self::Denied(p) => write!(f, "permission denied: {p}"),
        }
    }
}

/// Snapshot the process table (bounded).
pub fn snapshot_processes() -> Vec<ProcessRow> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut rows: Vec<ProcessRow> = Vec::new();
    for entry in entries.flatten() {
        if rows.len() >= MAX_PROCESSES {
            break;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(pid) = name.parse::<u32>() else {
            continue; // not a process directory
        };
        let base = entry.path();
        let comm = std::fs::read_to_string(base.join("comm"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let cmdline = std::fs::read_to_string(base.join("cmdline"))
            .map(|s| s.replace('\0', " ").trim().to_string())
            .unwrap_or_default();
        let uid = std::fs::read_to_string(base.join("status"))
            .ok()
            .and_then(|status| {
                status
                    .lines()
                    .find(|l| l.starts_with("Uid:"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|v| v.parse::<u32>().ok())
            })
            .unwrap_or(0);
        rows.push(ProcessRow {
            pid,
            name: comm,
            cmdline,
            uid,
        });
    }
    rows.sort_by_key(|r| r.pid);
    rows
}

/// Terminate a process: SIGTERM first, SIGKILL after `grace`.
///
/// The escalation happens on a worker thread so the async runtime never
/// blocks; the phone sees one button, the daemon does the right thing.
pub fn terminate(pid: u32, grace: std::time::Duration) -> Result<(), String> {
    if pid < 2 {
        // PID 0 addresses the caller's whole process group and PID 1 is init:
        // signalling either is a category error (and `kill -15 0` would take
        // down our own runner, as a test proved).
        return Err(format!("refusing to signal reserved pid {pid}"));
    }
    send_signal(pid, libc_signal::SIGTERM)?;
    if pid_vanished(pid) {
        return Ok(());
    }
    // Bounded: when every escalation slot is busy the escalation happens on the
    // caller's thread (already `spawn_blocking`'d) rather than on a new one, so
    // a burst of ProcKills cannot spawn unbounded threads.
    if !take_escalation_slot() {
        std::thread::sleep(grace);
        if !pid_vanished(pid) {
            let _ = send_signal(pid, libc_signal::SIGKILL);
        }
        return Ok(());
    }
    std::thread::spawn(move || {
        std::thread::sleep(grace);
        if !pid_vanished(pid) {
            let _ = send_signal(pid, libc_signal::SIGKILL);
        }
        release_escalation_slot();
    });
    Ok(())
}

/// Is the PID still present?
fn pid_vanished(pid: u32) -> bool {
    !Path::new(&format!("/proc/{pid}")).exists()
}

/// Send a signal to `pid` (wrapping libc's kill).
fn send_signal(pid: u32, signal: i32) -> Result<(), String> {
    // No libc dependency: use the std-free `kill` via `nix`-free FFI is not
    // available, so shell out to `kill` — present on every Linux system.
    let output = std::process::Command::new("kill")
        .arg(format!("-{signal}"))
        .arg(pid.to_string())
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// Signal numbers used by `terminate`.
mod libc_signal {
    /// SIGTERM (polite).
    pub const SIGTERM: i32 = 15;
    /// SIGKILL (force).
    pub const SIGKILL: i32 = 9;
}

/// Bounded slot pool for escalation threads (see [`MAX_ESCALATIONS`]).
static ESCALATION_SLOTS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Reserve one escalation slot; None when the pool is exhausted.
fn take_escalation_slot() -> bool {
    ESCALATION_SLOTS
        .try_update(
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
            |live| (live < MAX_ESCALATIONS).then_some(live + 1),
        )
        .is_ok()
}

fn release_escalation_slot() {
    ESCALATION_SLOTS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
}

/// Browse a directory under `root`, jailing symlink escapes.
pub fn browse(root: &Path, requested: &str) -> Result<Vec<FileRow>, TaskError> {
    // Resolve the requested path relative to root, then canonicalise the root
    // so symlinks inside it can't be used to hop out.
    let candidate = if requested.trim().is_empty() {
        root.to_path_buf()
    } else {
        root.join(requested.trim_start_matches('/'))
    };
    let canonical_root = root
        .canonicalize()
        .map_err(|_| TaskError::NotFound(root.display().to_string()))?;
    let canonical = candidate
        .canonicalize()
        .map_err(|_| TaskError::NotFound(candidate.display().to_string()))?;
    if !canonical.starts_with(&canonical_root) {
        return Err(TaskError::OutsideRoot(candidate.display().to_string()));
    }

    let entries = std::fs::read_dir(&canonical).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => TaskError::NotFound(canonical.display().to_string()),
        std::io::ErrorKind::PermissionDenied => TaskError::Denied(canonical.display().to_string()),
        _ => TaskError::Denied(e.to_string()),
    })?;

    let mut rows: Vec<FileRow> = Vec::new();
    for entry in entries.flatten() {
        if rows.len() >= MAX_ENTRIES {
            break;
        }
        let Ok(metadata) = entry.metadata() else {
            continue; // broken symlink or raced deletion
        };
        rows.push(FileRow {
            name: entry.file_name().to_string_lossy().to_string(),
            is_dir: metadata.is_dir(),
            size: metadata.len(),
            modified: metadata
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0),
        });
    }
    // Directories first, then name.
    rows.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_snapshot_is_bounded_and_populated() {
        let rows = snapshot_processes();
        assert!(!rows.is_empty(), "this test process must appear");
        assert!(rows.len() <= MAX_PROCESSES);
        assert!(rows.iter().all(|r| r.pid > 0));
        // Our own PID should be present with a command line.
        let me = std::process::id();
        assert!(rows.iter().any(|r| r.pid == me), "own pid {me} missing");
    }

    #[test]
    fn terminate_refuses_reserved_pids() {
        // PID 0 is the caller's process group and PID 1 is init: signalling
        // either is a category error (kill -15 0 kills our own runner).
        assert!(terminate(0, std::time::Duration::from_millis(50)).is_err());
        assert!(terminate(1, std::time::Duration::from_millis(50)).is_err());
    }

    #[test]
    fn terminate_reports_dead_pids() {
        // A PID that cannot exist on Linux (/proc/sys/kernel/pid_max is 4194304
        // by default; 999_999_999 is safely above any real pid).
        let err = terminate(999_999_999, std::time::Duration::from_millis(50))
            .unwrap_err();
        assert!(!err.is_empty(), "a dead pid must come back as an error");
    }

    /// The concurrency bound: escalation threads never exceed the cap.
    #[test]
    fn escalation_threads_are_bounded() {
        // Nobody is escalating, so a slot is free.
        assert!(take_escalation_slot());
        release_escalation_slot();

        // Exhaust the pool and check the cap holds.
        let mut held = 0;
        while take_escalation_slot() {
            held += 1;
            assert!(held <= MAX_ESCALATIONS, "the cap must hold");
        }
        assert_eq!(held, MAX_ESCALATIONS);
        for _ in 0..held {
            release_escalation_slot();
        }
        // And it is usable again afterwards.
        assert!(take_escalation_slot());
        release_escalation_slot();
    }

    #[test]
    fn browse_lists_real_directories() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.txt"), b"1").unwrap();
        std::fs::create_dir(dir.path().join("adir")).unwrap();
        let rows = browse(dir.path(), "").unwrap();
        assert!(rows.iter().any(|r| r.name == "b.txt" && !r.is_dir));
        // Directories sort first.
        assert!(rows[0].is_dir, "directories sort first");
    }

    #[test]
    fn browse_jails_symlink_escapes() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), b"x").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();

        let err = browse(root.path(), "escape").unwrap_err();
        assert!(
            matches!(err, TaskError::OutsideRoot(_)),
            "symlink escape must be jailed, got {err:?}"
        );
    }

    #[test]
    fn browse_jails_dotdot_escapes() {
        let root = tempfile::tempdir().unwrap();
        let err = browse(root.path(), "../../etc").unwrap_err();
        assert!(matches!(err, TaskError::OutsideRoot(_)) || matches!(err, TaskError::NotFound(_)));
    }

    #[test]
    fn browse_reports_missing_paths() {
        let root = tempfile::tempdir().unwrap();
        let err = browse(root.path(), "nope").unwrap_err();
        assert!(matches!(err, TaskError::NotFound(_)));
    }
}
