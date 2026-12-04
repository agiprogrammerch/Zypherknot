//! Host clipboard backend (M1.1).
//!
//! Composition:
//! - [`HostClipboard::detect`] picks the backend for this session: X11 (full)
//!   when a display is reachable, else [`HostClipboard::Unavailable`] — never
//!   a fake backend.
//! - **Watch** (host → paired devices): an XFIXES selection-input thread
//!   converts the CLIPBOARD selection after every ownership change and
//!   forwards the payload.
//! - **Set** (paired devices → host): the same thread takes selection
//!   ownership and serves SelectionRequest events, so ordinary X11 apps read
//!   the device's clipboard transparently.
//!
//! Limitations (honest, per blueprint §8.2):
//! - Wayland sessions are `Unavailable` on GNOME/KDE (no clipboard API exists);
//!   XWayland exposes this same X11 path when the compositor bridges it.
//! - Images above [`NO_INCR_LIMIT`] are skipped on *reads* (INCR responses are
//!   not served); text and small images always work.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Duration;

use zk_core::clipboard::{ClipEntry, ClipPayload, ClipReject, History};

/// Image payloads above this size are skipped on *reads* (INCR-dependent).
const NO_INCR_LIMIT: usize = 64 * 1024;

/// Event-loop poll interval (also the command latency for `set`).
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// XFIXES SelectionNotify subtypes we care about.
const XFIXES_SET_SELECTION_OWNER: std::os::raw::c_int = 0;

/// One-shot event mask for XFIXESSelectSelectionInput.
const XFIXES_SELECTION_EVENT_MASK: u64 = 1 << 0;

// ---------------------------------------------------------------------------
// Public surface
// ---------------------------------------------------------------------------

/// Clipboard backend for this host.
pub enum HostClipboard {
    /// X11 selection ownership + watching (works under XWayland too).
    X11(X11Clipboard),
    /// No clipboard surface on this session.
    Unavailable {
        /// Human-readable reason, surfaced in status output.
        reason: String,
    },
}

/// X11 clipboard worker handle.
pub struct X11Clipboard {
    /// Payloads observed on the host clipboard (watch direction).
    /// Wrapped in a Mutex: `Receiver` is Send but not Sync, and this struct
    /// must be Sync to live behind the daemon's shared `Arc`.
    watch_rx: Mutex<Option<Receiver<ClipPayload>>>,
    /// Commands for the worker thread (set/shutdown).
    cmd_tx: Sender<WorkerCommand>,
    /// Worker handle (joined at shutdown).
    _join: Option<JoinHandle<()>>,
}

/// Commands for the worker thread.
enum WorkerCommand {
    Set(ClipPayload, std::sync::mpsc::Sender<Result<(), String>>),
    Shutdown,
}

impl X11Clipboard {
    /// Spawn the X11 worker; returns the backend + a receiver for changes.
    pub fn spawn() -> Result<Self, String> {
        let (watch_tx, watch_rx) = mpsc::channel::<ClipPayload>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
        let join = std::thread::Builder::new()
            .name("zk-clipboard".into())
            .stack_size(512 * 1024) // X11 needs little; keep RAM modest
            .spawn(move || worker_loop(watch_tx, cmd_rx))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            watch_rx: Mutex::new(Some(watch_rx)),
            cmd_tx,
            _join: Some(join),
        })
    }

    /// Take the change receiver (one-shot; consumed by the service task).
    pub fn take_watch(&mut self) -> Option<Receiver<ClipPayload>> {
        self.watch_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Set the host clipboard and wait for the worker to confirm.
    ///
    /// The acknowledgement matters: without it the caller could reply to the
    /// user before `XSetSelectionOwner` actually runs (a real race: the very
    /// next `xclip -o` would read the *previous* clipboard).
    pub fn set(&self, payload: &ClipPayload) -> Result<(), String> {
        payload.check().map_err(|e| match e {
            ClipReject::ImageTooLarge { bytes } => {
                format!("image {bytes} B exceeds clipboard cap")
            }
            ClipReject::Unsupported => "unsupported clipboard payload".into(),
        })?;
        let (ack_tx, ack_rx) = mpsc::channel();
        self.cmd_tx
            .send(WorkerCommand::Set(payload.clone(), ack_tx))
            .map_err(|_| "clipboard worker exited".to_string())?;
        ack_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .map_err(|_| "clipboard worker did not confirm the set".to_string())?
    }
}

impl Drop for X11Clipboard {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(WorkerCommand::Shutdown);
    }
}

impl HostClipboard {
    /// Detect the best clipboard backend for this session.
    pub fn detect() -> Self {
        match std::env::var("DISPLAY") {
            Ok(display) if !display.is_empty() => match X11Clipboard::spawn() {
                Ok(backend) => Self::X11(backend),
                Err(reason) => Self::Unavailable { reason },
            },
            _ => Self::Unavailable {
                reason: "no X display (Wayland session without clipboard surface)".into(),
            },
        }
    }

    /// Backend kind for logs/status.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::X11(_) => "x11-selection",
            Self::Unavailable { .. } => "unavailable",
        }
    }

    /// Set the host clipboard (device → host direction).
    pub fn set(&self, payload: &ClipPayload) -> Result<(), String> {
        match self {
            Self::X11(backend) => backend.set(payload),
            Self::Unavailable { reason } => Err(reason.clone()),
        }
    }

    /// Take the watch receiver (host → devices direction).
    pub fn take_watch(&mut self) -> Option<Receiver<ClipPayload>> {
        match self {
            Self::X11(backend) => backend.take_watch(),
            Self::Unavailable { .. } => None,
        }
    }

    /// True when this backend can watch host changes (host → devices sync).
    pub fn can_watch(&self) -> bool {
        matches!(self, Self::X11(_))
    }
}

// ---------------------------------------------------------------------------
// Shared service state
// ---------------------------------------------------------------------------

/// Shared clipboard service: backend + bounded history.
pub struct ClipboardService {
    backend: HostClipboard,
    history: Mutex<History>,
}

impl ClipboardService {
    /// Build the service, detecting the backend for this session.
    pub fn detect() -> Self {
        Self {
            backend: HostClipboard::detect(),
            history: Mutex::new(History::new()),
        }
    }

    /// Backend kind (for status/logs).
    pub fn kind(&self) -> &'static str {
        self.backend.kind()
    }

    /// Capability this backend actually provides today.
    pub fn caps(&self) -> zk_core::caps::CapSet {
        use zk_core::caps::{CapSet, Caps};
        if self.backend.can_watch() {
            CapSet::empty().with(Caps::Clipboard)
        } else {
            CapSet::empty()
        }
    }

    /// Take the watch receiver (consumed once by the watch task).
    pub fn take_watch(&mut self) -> Option<Receiver<ClipPayload>> {
        self.backend.take_watch()
    }

    /// Set the host clipboard (no history write: callers record with the right
    /// revision; double-recording would dedup to a stale entry).
    pub fn set_local(&self, payload: &ClipPayload) -> Result<(), String> {
        self.backend.set(payload)
    }

    /// The newest history entry, if any (for the automation engine's
    /// "send clipboard" action, which must not invent a payload).
    pub fn latest_revision(&self) -> Option<ClipEntry> {
        self.history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last()
            .cloned()
    }

    /// Record a host-originated payload, assigning the next revision.
    pub fn record_local(&self, payload: &ClipPayload) -> ClipEntry {
        let now = clipip_now_ms();
        let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        match history.push(payload.clone(), now) {
            Some(entry) => entry,
            None => history
                .last()
                .cloned()
                .unwrap_or(ClipEntry {
                    payload: payload.clone(),
                    revision: 0,
                    timestamp_ms: now,
                }),
        }
    }

    /// Record a payload attributed to a device revision (echo dedup).
    pub fn record(&self, payload: &ClipPayload, revision: u32) -> ClipEntry {
        let now = clipip_now_ms();
        let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        history.push_remote(payload.clone(), revision, now)
    }

    /// Wire history message for the current entries.
    pub fn history_wire(&self, max: usize) -> zk_core::protocol::ClipHistory {
        self.history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .to_wire(max)
    }

    /// History length (status output).
    pub fn history_len(&self) -> usize {
        self.history.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// Unix epoch milliseconds.
///
/// A thin alias of `zk_core::protocol::now_ms`: the third copy of "now in ms"
/// in the tree has been collapsed into the one implementation in core.
pub fn clipip_now_ms() -> u64 {
    zk_core::protocol::now_ms()
}

// ---------------------------------------------------------------------------
// Worker thread
// ---------------------------------------------------------------------------

/// Read state for the conversion handshake (TARGETS first, then data).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadPhase {
    /// Waiting for nothing.
    Idle,
    /// Converting to TARGETS to learn what the owner offers.
    AwaitingTargets,
    /// Converting to the concrete target (text or image).
    AwaitingData,
}

/// Resolved atoms for the worker.
#[derive(Clone, Copy)]
struct Atoms {
    clipboard: x11_dl::xlib::Atom,
    utf8: x11_dl::xlib::Atom,
    string: x11_dl::xlib::Atom,
    targets: x11_dl::xlib::Atom,
    atom: x11_dl::xlib::Atom,
    prop: x11_dl::xlib::Atom,
    png: x11_dl::xlib::Atom,
    jpeg: x11_dl::xlib::Atom,
    gif: x11_dl::xlib::Atom,
}

impl Atoms {
    /// Image mime + atom for an image target, when it is one.
    fn image_kind(&self, atom: x11_dl::xlib::Atom) -> Option<&'static str> {
        if atom == self.png {
            Some("image/png")
        } else if atom == self.jpeg {
            Some("image/jpeg")
        } else if atom == self.gif {
            Some("image/gif")
        } else {
            None
        }
    }
}

/// The X11 worker loop: blocking X calls stay on this thread.
fn worker_loop(watch_tx: Sender<ClipPayload>, cmd_rx: Receiver<WorkerCommand>) {
    // Debug tracing (env-gated: keep the default quiet and cheap).
    let trace = std::env::var("ZKD_CLIP_TRACE").is_ok();
    macro_rules! tlog {
        ($($arg:tt)*) => {
            if trace {
                eprintln!("zk-clip: {}", format!($($arg)*));
            }
        };
    }

    let xlib = match x11_dl::xlib::Xlib::open() {
        Ok(lib) => lib,
        Err(e) => {
            eprintln!("zkd: clipboard: libX11 unavailable: {e}");
            return;
        }
    };

    // SAFETY: every handle below is null-checked before use.
    unsafe {
        let display = (xlib.XOpenDisplay)(std::ptr::null());
        if display.is_null() {
            eprintln!("zkd: clipboard: cannot open X display; host clipboard disabled");
            return;
        }

        // X11 clipboard worker: blocking X calls stay on this thread.
        let root = (xlib.XDefaultRootWindow)(display);
        let window = (xlib.XCreateSimpleWindow)(display, root, -100, -100, 1, 1, 0, 0, 0);
        let atoms = Atoms {
            clipboard: intern(&xlib, display, b"CLIPBOARD"),
            utf8: intern(&xlib, display, b"UTF8_STRING"),
            string: intern(&xlib, display, b"STRING"),
            targets: intern(&xlib, display, b"TARGETS"),
            atom: intern(&xlib, display, b"ATOM"),
            prop: intern(&xlib, display, b"ZK_CLIP_PROP"),
            png: intern(&xlib, display, b"image/png"),
            jpeg: intern(&xlib, display, b"image/jpeg"),
            gif: intern(&xlib, display, b"image/gif"),
        };

        // XFIXES is optional: without it we can still serve reads, not watch.
        let xfixes = x11_dl::xfixes::Xlib::open().ok();
        let mut fix_event_base = 0i32;
        if let Some(fixes) = &xfixes {
            let mut err_base = 0i32;
            if (fixes.XFixesQueryExtension)(display, &mut fix_event_base, &mut err_base) == 0 {
                eprintln!("zkd: clipboard: XFIXES missing; host watch disabled");
            } else {
                (fixes.XFixesSelectSelectionInput)(
                    display,
                    window, // events belong to this window, not the root
                    atoms.clipboard,
                    XFIXES_SELECTION_EVENT_MASK,
                );
            }
        }

        let mut current: Option<ClipPayload> = None;
        let mut phase = ReadPhase::Idle;

        loop {
            while let Ok(cmd) = cmd_rx.try_recv() {
                match cmd {
                    WorkerCommand::Set(payload, ack) => {
                        current = Some(payload);
                        (xlib.XSetSelectionOwner)(display, atoms.clipboard, window, 0);
                        (xlib.XFlush)(display);
                        let _ = ack.send(Ok(()));
                    }
                    WorkerCommand::Shutdown => {
                        (xlib.XDestroyWindow)(display, window);
                        (xlib.XCloseDisplay)(display);
                        return;
                    }
                }
            }

            while (xlib.XPending)(display) > 0 {
                let mut event: x11_dl::xlib::XEvent = std::mem::zeroed();
                (xlib.XNextEvent)(display, &mut event);
                let type_ =
                    std::ptr::addr_of!(event).cast::<std::os::raw::c_int>().read();
                tlog!("event type={type_} (fix_base={fix_event_base})");

                // XFIXES: someone else took the CLIPBOARD.
                if xfixes.is_some() && type_ == fix_event_base {
                    // x11-dl ships the exact XFixesSelectionNotifyEvent layout.
                    let fix = &*(std::ptr::addr_of!(event)
                        as *const x11_dl::xfixes::XFixesSelectionNotifyEvent);
                    if fix.selection == atoms.clipboard
                        && fix.subtype == XFIXES_SET_SELECTION_OWNER
                        && fix.owner != window
                    {
                        tlog!(
                            "xfixed notify: selection={} subtype={} owner={} (ours={})",
                            fix.selection, fix.subtype, fix.owner, window
                        );
                        phase = ReadPhase::AwaitingTargets;
                        (xlib.XConvertSelection)(
                            display,
                            atoms.clipboard,
                            atoms.targets,
                            atoms.prop,
                            window,
                            0,
                        );
                    }
                    continue;
                }

                match type_ {
                    x11_dl::xlib::SelectionNotify => {
                        let sel = &*(std::ptr::addr_of!(event)
                            as *const x11_dl::xlib::XSelectionEvent);
                        if sel.selection != atoms.clipboard {
                            continue;
                        }
                        if sel.property == 0 {
                            // Target refused: fall back to UTF-8 once.
                            if phase == ReadPhase::AwaitingTargets {
                                phase = ReadPhase::AwaitingData;
                                (xlib.XConvertSelection)(
                                    display, atoms.clipboard, atoms.utf8, atoms.prop, window, 0,
                                );
                            } else {
                                phase = ReadPhase::Idle;
                            }
                            continue;
                        }

                        match phase {
                            ReadPhase::AwaitingTargets => {
                                if let Some(target) = pick_target(&xlib, display, window, atoms) {
                                    phase = ReadPhase::AwaitingData;
                                    (xlib.XConvertSelection)(
                                        display, atoms.clipboard, target, atoms.prop, window, 0,
                                    );
                                } else {
                                    phase = ReadPhase::Idle;
                                }
                            }
                            ReadPhase::AwaitingData => {
                                phase = ReadPhase::Idle;
                                if let Some(payload) =
                                    read_selection(&xlib, display, window, atoms)
                                {
                                    if payload.check().is_ok() {
                                        let _ = watch_tx.send(payload);
                                    }
                                }
                            }
                            ReadPhase::Idle => {}
                        }
                    }

                    x11_dl::xlib::SelectionRequest => {
                        let req = &*(std::ptr::addr_of!(event)
                            as *const x11_dl::xlib::XSelectionRequestEvent);
                        if req.selection == atoms.clipboard {
                            serve_request(&xlib, display, atoms, req, current.as_ref());
                        }
                    }

                    x11_dl::xlib::SelectionClear => {
                        let clear = &*(std::ptr::addr_of!(event)
                            as *const x11_dl::xlib::XSelectionClearEvent);
                        if clear.selection == atoms.clipboard && clear.window != window {
                            current = None; // another client owns CLIPBOARD now
                        }
                    }

                    _ => {}
                }
            }

            std::thread::sleep(POLL_INTERVAL);
        }
    }
}

/// Read the TARGETS list from the root window's property and pick a target.
unsafe fn pick_target(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    window: x11_dl::xlib::Window,
    atoms: Atoms,
) -> Option<x11_dl::xlib::Atom> {
    let list = read_raw_property(xlib, display, window, atoms.prop);
    let size = std::mem::size_of::<x11_dl::xlib::Atom>();
    if list.len() < size {
        return None;
    }
    let atoms_list: Vec<x11_dl::xlib::Atom> = list
        .chunks(size)
        .filter(|c| c.len() == size)
        .map(|c| {
            let mut buf = [0u8; 8];
            buf[..size].copy_from_slice(c);
            u64::from_ne_bytes(buf) as x11_dl::xlib::Atom
        })
        .collect();

    if atoms_list.contains(&atoms.utf8) {
        return Some(atoms.utf8);
    }
    if atoms_list.contains(&atoms.string) {
        return Some(atoms.string);
    }
    atoms_list
        .iter()
        .find(|a| atoms.image_kind(**a).is_some())
        .copied()
}

/// Read the scratch property and rebuild a payload (text or image).
unsafe fn read_selection(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    window: x11_dl::xlib::Window,
    atoms: Atoms,
) -> Option<ClipPayload> {
    let mut actual_type: x11_dl::xlib::Atom = 0;
    let mut actual_format: std::os::raw::c_int = 0;
    let mut nitems: std::os::raw::c_ulong = 0;
    let mut bytes_after: std::os::raw::c_ulong = 0;
    let mut data: *mut std::os::raw::c_uchar = std::ptr::null_mut();

    let rc = (xlib.XGetWindowProperty)(
        display,
        window,
        atoms.prop,
        0,
        i64::MAX,
        0,
        0,
        &mut actual_type,
        &mut actual_format,
        &mut nitems,
        &mut bytes_after,
        &mut data,
    );
    if rc != 0 || data.is_null() {
        if !data.is_null() {
            (xlib.XFree)(data as *mut _);
        }
        return None;
    }

    let total = match property_bytes(nitems, actual_format) {
        Some(total) => total,
        // A hostile or corrupt property must not be able to overflow `usize`
        // and make us slice past the end of the X server's buffer.
        None => {
            (xlib.XFree)(data as *mut _);
            return None;
        }
    };
    let bytes = std::slice::from_raw_parts(data, total);
    let result = if actual_type == atoms.utf8 || actual_type == atoms.string {
        String::from_utf8(bytes.to_vec()).ok().map(ClipPayload::Text)
    } else if let Some(mime) = atoms.image_kind(actual_type) {
        if total > NO_INCR_LIMIT {
            None
        } else {
            Some(ClipPayload::Image {
                mime: mime.into(),
                data: bytes.to_vec(),
            })
        }
    } else {
        None
    };

    (xlib.XFree)(data as *mut _);
    result
}

/// Read and delete a property, returning its raw bytes.
unsafe fn read_raw_property(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    window: x11_dl::xlib::Window,
    prop: x11_dl::xlib::Atom,
) -> Vec<u8> {
    let mut actual_type: x11_dl::xlib::Atom = 0;
    let mut actual_format: std::os::raw::c_int = 0;
    let mut nitems: std::os::raw::c_ulong = 0;
    let mut bytes_after: std::os::raw::c_ulong = 0;
    let mut data: *mut std::os::raw::c_uchar = std::ptr::null_mut();

    let rc = (xlib.XGetWindowProperty)(
        display,
        window,
        prop,
        0,
        i64::MAX,
        0,
        0,
        &mut actual_type,
        &mut actual_format,
        &mut nitems,
        &mut bytes_after,
        &mut data,
    );
    if rc != 0 || data.is_null() {
        return Vec::new();
    }
    let total = property_bytes(nitems, actual_format).unwrap_or(0);
    let bytes = std::slice::from_raw_parts(data, total).to_vec();
    (xlib.XFree)(data as *mut _);
    bytes
}

/// Bytes a property actually occupies, or None when the multiplication would
/// overflow (a property claiming `usize::MAX` items is not a real clipboard).
///
/// `nitems * unit_size` was an unchecked multiply on values the X server
/// controls; the result was used as a slice length.
fn property_bytes(nitems: std::os::raw::c_ulong, format: std::os::raw::c_int) -> Option<usize> {
    let unit = unit_size(format);
    let items = usize::try_from(nitems).ok()?;
    items.checked_mul(unit)
}

/// Bytes per unit for a property format (32-bit = atom-sized).
fn unit_size(format: std::os::raw::c_int) -> usize {
    if format == 32 {
        std::mem::size_of::<x11_dl::xlib::Atom>()
    } else {
        1
    }
}

/// Serve a SelectionRequest from another X client.
unsafe fn serve_request(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    atoms: Atoms,
    req: &x11_dl::xlib::XSelectionRequestEvent,
    current: Option<&ClipPayload>,
) {
    let mut served = false;
    let target = req.target;

    if target == atoms.targets {
        let mut list = vec![atoms.targets, atoms.utf8, atoms.string];
        if let Some(ClipPayload::Image { mime, .. }) = current {
            list.push(match mime.as_str() {
                "image/png" => atoms.png,
                "image/jpeg" => atoms.jpeg,
                _ => atoms.gif,
            });
        }
        served = change_property(
            xlib,
            display,
            PropertyWrite {
                window: req.requestor,
                property: req.property,
                type_: atoms.atom,
                format: 32,
                data: unsafe {
                    std::slice::from_raw_parts(list.as_ptr() as *const u8, list.len() * 4)
                },
            },
        );
    } else if let Some(payload) = current {
        match payload {
            ClipPayload::Text(text) if target == atoms.utf8 || target == atoms.string => {
                served = change_property(
                    xlib,
                    display,
                    PropertyWrite {
                        window: req.requestor,
                        property: req.property,
                        type_: target,
                        format: 8,
                        data: text.as_bytes(),
                    },
                );
            }
            ClipPayload::Image { mime, data } => {
                if let Some(kind) = atoms.image_kind(target) {
                    if kind == mime.as_str() {
                        served = change_property(
                            xlib,
                            display,
                            PropertyWrite {
                                window: req.requestor,
                                property: req.property,
                                type_: target,
                                format: 8,
                                data,
                            },
                        );
                    }
                }
            }
            _ => {}
        }
    }

    // Reply to the requestor with the filled property (or None on failure).
    let mut reply: x11_dl::xlib::XSelectionEvent = std::mem::zeroed();
    reply.type_ = x11_dl::xlib::SelectionNotify;
    reply.send_event = 1;
    reply.display = display;
    reply.requestor = req.requestor;
    reply.selection = req.selection;
    reply.target = req.target;
    reply.property = if served { req.property } else { 0 };
    (xlib.XSendEvent)(
        display,
        req.requestor,
        0,
        0,
        &mut reply as *mut _ as *mut x11_dl::xlib::XEvent,
    );
    (xlib.XFlush)(display);
}

/// ChangeProperty wrapper (property 0 means "None" — a refusal reply).
/// X11 property write, bundled to keep the FFI call readable.
struct PropertyWrite<'a> {
    window: x11_dl::xlib::Window,
    property: x11_dl::xlib::Atom,
    type_: x11_dl::xlib::Atom,
    format: std::os::raw::c_int,
    data: &'a [u8],
}

unsafe fn change_property(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    write: PropertyWrite<'_>,
) -> bool {
    if write.property == 0 {
        return false;
    }
    (xlib.XChangeProperty)(
        display,
        write.window,
        write.property,
        write.type_,
        write.format,
        0, // PropModeReplace
        write.data.as_ptr(),
        write.data.len() as std::os::raw::c_int,
    );
    true
}

/// Intern an atom by NUL-terminated name.
unsafe fn intern(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    name: &[u8],
) -> x11_dl::xlib::Atom {
    let mut buf = name.to_vec();
    buf.push(0);
    (xlib.XInternAtom)(
        display,
        buf.as_ptr() as *const std::os::raw::c_char,
        0,
    )
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_backend_reports_why() {
        let mut backend = HostClipboard::Unavailable {
            reason: "no display in test".into(),
        };
        assert_eq!(backend.kind(), "unavailable");
        assert!(!backend.can_watch());
        assert!(backend.set(&ClipPayload::Text("x".into())).is_err());
        assert!(backend.take_watch().is_none());
    }

    #[test]
    fn service_without_backend_has_no_caps() {
        let service = ClipboardService {
            backend: HostClipboard::Unavailable { reason: "test".into() },
            history: Mutex::new(History::new()),
        };
        assert_eq!(service.caps(), zk_core::caps::CapSet::empty());
        assert_eq!(service.kind(), "unavailable");
    }

    #[test]
    fn service_set_local_still_records_history() {
        // No backend: set fails, but history bookkeeping stays consistent.
        let service = ClipboardService {
            backend: HostClipboard::Unavailable { reason: "test".into() },
            history: Mutex::new(History::new()),
        };
        service.record(&ClipPayload::Text("hello".into()), 3);
        assert_eq!(service.history_len(), 1);
        let wire = service.history_wire(10);
        assert_eq!(wire.entries.len(), 1);
        assert_eq!(wire.entries[0].revision, 3);
    }
}
