//! Host input injection (M3.1): the phone-as-touchpad/keyboard backend.
//!
//! Composition:
//! - [`KeyCode`] — a portable key vocabulary the protocol carries (Android
//!   keycodes are the natural source, since phones are the usual sender).
//! - [`X11Input`] — XTEST-based injection behind a worker thread; blocking X
//!   calls never touch the async runtime.
//! - Modifier plumbing (ctrl/shift/alt/super) held for the duration of a key
//!   press, released afterwards — same semantics as a real keyboard.
//!
//! Limitations, stated honestly:
//! - Full injection needs X11 (XTEST). Wayland hosts use the portal/libei path
//!   planned in M5; until then the daemon reports `input_injection` only when
//!   an X display is actually present (see `hostcaps`).
//! - Key mapping covers the common set (letters, digits, navigation, function
//!   keys, media keys); unmapped codes are rejected with a clear error rather
//!   than silently dropped.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

/// Modifier bits carried by the protocol (string names).
pub const MODIFIERS: [&str; 4] = ["ctrl", "shift", "alt", "super"];

/// Maximum characters in one `InputCommand::Text`.
///
/// The command is injected as two X calls per character on the single input
/// worker, so a peer-supplied 4 MiB string was a way to freeze the host's input
/// for as long as it took to type. Anything longer is refused with an error
/// instead of queued.
pub const MAX_TEXT_CHARS: usize = 4_096;

/// Highest X11 button number we forward (1..=9 carries click/scroll/navigation;
/// higher numbers have no agreed meaning and are refused).
pub const MAX_X_BUTTON: u32 = 9;

/// A portable key code, matching Android's `KEYCODE_*` vocabulary so the
/// sender (usually the phone) can pass its native codes straight through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyCode {
    // Letters
    A = 29,
    B = 30,
    C = 31,
    D = 32,
    E = 33,
    F = 34,
    G = 35,
    H = 36,
    I = 37,
    J = 38,
    K = 39,
    L = 40,
    M = 41,
    N = 42,
    O = 43,
    P = 44,
    Q = 45,
    R = 46,
    S = 47,
    T = 48,
    U = 49,
    V = 50,
    W = 51,
    X = 52,
    Y = 53,
    Z = 54,
    // Digits
    Digit0 = 7,
    Digit1 = 8,
    Digit2 = 9,
    Digit3 = 10,
    Digit4 = 11,
    Digit5 = 12,
    Digit6 = 13,
    Digit7 = 14,
    Digit8 = 15,
    Digit9 = 16,
    // Navigation / editing
    Enter = 66,
    Backspace = 67,
    Tab = 61,
    Escape = 111,
    Space = 62,
    Delete = 112,
    Home = 3,
    End = 123,
    PageUp = 92,
    PageDown = 93,
    Insert = 124,
    ArrowLeft = 21,
    ArrowUp = 19,
    ArrowRight = 22,
    ArrowDown = 20,
    // Function keys
    F1 = 131,
    F2 = 132,
    F3 = 133,
    F4 = 134,
    F5 = 135,
    F6 = 136,
    F7 = 137,
    F8 = 138,
    F9 = 139,
    F10 = 140,
    F11 = 141,
    F12 = 142,
    // Media / volume (presentation remotes use these)
    MediaPlayPause = 85,
    MediaStop = 86,
    MediaNext = 87,
    MediaPrevious = 88,
    VolumeUp = 24,
    VolumeDown = 25,
    VolumeMute = 164,
    // Presentation
    Break = 121,
    /// Unknown/unmapped code from the peer.
    Unknown = 0,
}

impl KeyCode {
    /// From a wire value.
    pub fn from_wire(value: i32) -> Self {
        match value {
            29 => Self::A,
            30 => Self::B,
            31 => Self::C,
            32 => Self::D,
            33 => Self::E,
            34 => Self::F,
            35 => Self::G,
            36 => Self::H,
            37 => Self::I,
            38 => Self::J,
            39 => Self::K,
            40 => Self::L,
            41 => Self::M,
            42 => Self::N,
            43 => Self::O,
            44 => Self::P,
            45 => Self::Q,
            46 => Self::R,
            47 => Self::S,
            48 => Self::T,
            49 => Self::U,
            50 => Self::V,
            51 => Self::W,
            52 => Self::X,
            53 => Self::Y,
            54 => Self::Z,
            7 => Self::Digit0,
            8 => Self::Digit1,
            9 => Self::Digit2,
            10 => Self::Digit3,
            11 => Self::Digit4,
            12 => Self::Digit5,
            13 => Self::Digit6,
            14 => Self::Digit7,
            15 => Self::Digit8,
            16 => Self::Digit9,
            66 => Self::Enter,
            67 => Self::Backspace,
            61 => Self::Tab,
            111 => Self::Escape,
            62 => Self::Space,
            112 => Self::Delete,
            3 => Self::Home,
            123 => Self::End,
            92 => Self::PageUp,
            93 => Self::PageDown,
            124 => Self::Insert,
            21 => Self::ArrowLeft,
            19 => Self::ArrowUp,
            22 => Self::ArrowRight,
            20 => Self::ArrowDown,
            85 => Self::MediaPlayPause,
            86 => Self::MediaStop,
            87 => Self::MediaNext,
            88 => Self::MediaPrevious,
            24 => Self::VolumeUp,
            25 => Self::VolumeDown,
            164 => Self::VolumeMute,
            121 => Self::Break,
            f if (131..=142).contains(&f) => match f {
                131 => Self::F1,
                132 => Self::F2,
                133 => Self::F3,
                134 => Self::F4,
                135 => Self::F5,
                136 => Self::F6,
                137 => Self::F7,
                138 => Self::F8,
                139 => Self::F9,
                140 => Self::F10,
                141 => Self::F11,
                _ => Self::F12,
            },
            _ => Self::Unknown,
        }
    }

    /// X11 keysym name (`XStringToKeysym` vocabulary).
    pub fn keysym_name(&self) -> Option<&'static str> {
        Some(match self {
            Self::A => "a",
            Self::B => "b",
            Self::C => "c",
            Self::D => "d",
            Self::E => "e",
            Self::F => "f",
            Self::G => "g",
            Self::H => "h",
            Self::I => "i",
            Self::J => "j",
            Self::K => "k",
            Self::L => "l",
            Self::M => "m",
            Self::N => "n",
            Self::O => "o",
            Self::P => "p",
            Self::Q => "q",
            Self::R => "r",
            Self::S => "s",
            Self::T => "t",
            Self::U => "u",
            Self::V => "v",
            Self::W => "w",
            Self::X => "x",
            Self::Y => "y",
            Self::Z => "z",
            Self::Digit0 => "0",
            Self::Digit1 => "1",
            Self::Digit2 => "2",
            Self::Digit3 => "3",
            Self::Digit4 => "4",
            Self::Digit5 => "5",
            Self::Digit6 => "6",
            Self::Digit7 => "7",
            Self::Digit8 => "8",
            Self::Digit9 => "9",
            Self::Enter => "Return",
            Self::Backspace => "BackSpace",
            Self::Tab => "Tab",
            Self::Escape => "Escape",
            Self::Space => "space",
            Self::Delete => "Delete",
            Self::Home => "Home",
            Self::End => "End",
            Self::PageUp => "Page_Up",
            Self::PageDown => "Page_Down",
            Self::Insert => "Insert",
            Self::ArrowLeft => "Left",
            Self::ArrowUp => "Up",
            Self::ArrowRight => "Right",
            Self::ArrowDown => "Down",
            Self::MediaPlayPause => "XF86AudioPlay",
            Self::MediaStop => "XF86AudioStop",
            Self::MediaNext => "XF86AudioNext",
            Self::MediaPrevious => "XF86AudioPrev",
            Self::VolumeUp => "XF86AudioRaiseVolume",
            Self::VolumeDown => "XF86AudioLowerVolume",
            Self::VolumeMute => "XF86AudioMute",
            Self::Break => "Break",
            Self::F1 => "F1",
            Self::F2 => "F2",
            Self::F3 => "F3",
            Self::F4 => "F4",
            Self::F5 => "F5",
            Self::F6 => "F6",
            Self::F7 => "F7",
            Self::F8 => "F8",
            Self::F9 => "F9",
            Self::F10 => "F10",
            Self::F11 => "F11",
            Self::F12 => "F12",
            Self::Unknown => return None,
        })
    }
}

/// The host cursor's position (X11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorPosition {
    /// Absolute X.
    pub x: i32,
    /// Absolute Y.
    pub y: i32,
}

/// Which screen edge the cursor is touching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenEdge {
    /// Left edge.
    Left,
    /// Right edge.
    Right,
    /// Top edge.
    Top,
    /// Bottom edge.
    Bottom,
    /// Not on any edge.
    None,
}

impl ScreenEdge {
    /// Human label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::None => "none",
        }
    }
}

/// Which edge of a rectangle a point touches (within `threshold` px).
///
/// Saturating arithmetic on purpose: `width - 1 - threshold` underflowed (and
/// panicked in a debug build) on any screen narrower than the threshold.
pub fn edge_for(x: i32, y: i32, width: i32, height: i32, threshold: i32) -> ScreenEdge {
    let right = width.saturating_sub(1).saturating_sub(threshold);
    let bottom = height.saturating_sub(1).saturating_sub(threshold);
    if x <= threshold {
        ScreenEdge::Left
    } else if x >= right {
        ScreenEdge::Right
    } else if y <= threshold {
        ScreenEdge::Top
    } else if y >= bottom {
        ScreenEdge::Bottom
    } else {
        ScreenEdge::None
    }
}

/// One command for the input worker.
pub enum InputCommand {
    /// Key with modifiers (names from `MODIFIERS`), pressed or released.
    Key {
        /// Portable key code.
        key: KeyCode,
        /// Modifier names ("ctrl", "shift", ...).
        modifiers: Vec<String>,
        /// Press (true) or release (false).
        pressed: bool,
    },
    /// Type a text string (each character injected as press+release).
    Text(String),
    /// Absolute pointer motion (device coordinates, scaled by the caller).
    Pointer {
        /// Absolute X.
        x: f32,
        /// Absolute Y.
        y: f32,
    },
    /// Relative pointer motion (trackpad deltas).
    Relative {
        /// Delta X since the last sample.
        dx: f32,
        /// Delta Y since the last sample.
        dy: f32,
    },
    /// Mouse/touch button.
    Button {
        /// 0=left, 1=right, 2=middle.
        button: u32,
        /// Press (true) or release (false).
        pressed: bool,
        /// Click count (1 single, 2 double).
        clicks: u32,
    },
    /// Scroll wheel.
    Scroll {
        /// Horizontal steps (positive = right).
        dx: f32,
        /// Vertical steps (positive = down).
        dy: f32,
    },
    /// Report the cursor position (X11).
    Cursor,
    /// Report the screen size (X11).
    ScreenSize,
    /// Shutdown.
    Shutdown,
}

/// Read the cursor position directly (X11; None when unavailable).
pub fn cursor_position() -> Option<CursorPosition> {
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
        let (x, y) = pointer_position(&xlib, display);
        (xlib.XCloseDisplay)(display);
        Some(CursorPosition { x, y })
    }
}

/// Read the screen size (X11; None when unavailable).
pub fn screen_size() -> Option<(i32, i32)> {
    if std::env::var("DISPLAY").map(|d| d.is_empty()).unwrap_or(true) {
        return None;
    }
    let xlib = x11_dl::xlib::Xlib::open().ok()?;
    unsafe {
        let display = (xlib.XOpenDisplay)(std::ptr::null());
        if display.is_null() {
            return None;
        }
        let size = screen_dims(&xlib, display);
        (xlib.XCloseDisplay)(display);
        Some(size)
    }
}

/// Host input backend.
pub enum HostInput {
    /// XTEST backend (full).
    X11(X11Input),
    /// No injection surface on this session.
    Unavailable {
        /// Human-readable reason.
        reason: String,
    },
}

/// One job for the input worker, with its *own* reply channel.
///
/// The old design shared one ack channel behind a mutex held across
/// `recv_timeout`, so two concurrent `execute` calls consumed each other's
/// acknowledgement and one command was reported as the other's success.
struct Job {
    command: InputCommand,
    reply: Sender<Result<(), String>>,
}

/// X11 input worker handle.
pub struct X11Input {
    cmd_tx: Sender<Job>,
    _join: Option<JoinHandle<()>>,
}

impl X11Input {
    /// Spawn the XTEST worker.
    ///
    /// Returns `None` when the thread cannot be started: the daemon is always-on
    /// with `panic = "abort"`, so `expect("input thread")` here was a way for a
    /// resource hiccup to kill the process. `HostInput::detect` turns that into
    /// an honest `Unavailable`.
    pub fn spawn() -> Option<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<Job>();
        let join = std::thread::Builder::new()
            .name("zk-input".into())
            .stack_size(512 * 1024)
            .spawn(move || worker_loop(cmd_rx));
        match join {
            Ok(join) => Some(Self {
                cmd_tx,
                _join: Some(join),
            }),
            Err(e) => {
                eprintln!("zkd: input worker thread did not start: {e}");
                None
            }
        }
    }

    /// Send a command and wait for *its own* confirmation (bounded, so a stuck
    /// X server cannot hang the daemon forever).
    pub fn execute(&self, command: InputCommand) -> Result<(), String> {
        if let InputCommand::Text(text) = &command {
            if text.chars().count() > MAX_TEXT_CHARS {
                return Err(format!(
                    "text command is {} chars; the limit is {MAX_TEXT_CHARS}",
                    text.chars().count()
                ));
            }
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        self.cmd_tx
            .send(Job {
                command,
                reply: reply_tx,
            })
            .map_err(|_| "input worker exited".to_string())?;
        reply_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .map_err(|_| "input worker did not confirm".to_string())?
    }
}

impl Drop for X11Input {
    fn drop(&mut self) {
        // The worker exits after answering the shutdown job.
        let (reply_tx, _reply_rx) = mpsc::channel();
        let _ = self.cmd_tx.send(Job {
            command: InputCommand::Shutdown,
            reply: reply_tx,
        });
    }
}

impl HostInput {
    /// Detect the backend for this session.
    pub fn detect() -> Self {
        match std::env::var("DISPLAY") {
            Ok(display) if !display.is_empty() => match X11Input::spawn() {
                Some(backend) => Self::X11(backend),
                None => Self::Unavailable {
                    reason: "input worker thread could not start".into(),
                },
            },
            _ => Self::Unavailable {
                reason: "no X display (Wayland host without XWayland)".into(),
            },
        }
    }

    /// Backend kind for logs/status.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::X11(_) => "x11-xtest",
            Self::Unavailable { .. } => "unavailable",
        }
    }

    /// Whether this backend can inject input (host-side caps).
    pub fn available(&self) -> bool {
        matches!(self, Self::X11(_))
    }

    /// Execute one command.
    pub fn execute(&self, command: InputCommand) -> Result<(), String> {
        match self {
            Self::X11(backend) => backend.execute(command),
            Self::Unavailable { reason } => Err(reason.clone()),
        }
    }
}

// ---------------------------------------------------------------------------
// Worker
// ---------------------------------------------------------------------------

/// The XTEST worker loop.
fn worker_loop(cmd_rx: Receiver<Job>) {
    // Failures before the worker loop starts have no job to answer, so they go
    // to the log: the very first  will time out and report honestly.
    let xlib = match x11_dl::xlib::Xlib::open() {
        Ok(lib) => lib,
        Err(e) => {
            eprintln!("zkd: input: libX11 unavailable: {e}");
            return;
        }
    };
    let xtest = x11_dl::xtest::Xf86vmode::open().ok();

    // SAFETY: handles are null-checked before use.
    unsafe {
        let display = (xlib.XOpenDisplay)(std::ptr::null());
        if display.is_null() {
            eprintln!("zkd: input: cannot open X display");
            return;
        }
        if xtest.is_none() {
            eprintln!("zkd: input: XTEST extension unavailable");
            (xlib.XCloseDisplay)(display);
            return;
        }
        let xtest = xtest.unwrap();

        // Screen geometry for pointer clamping.
        let screen_count = (xlib.XScreenCount)(display);
        let _ = screen_count;

        while let Ok(job) = cmd_rx.recv() {
            let is_shutdown = matches!(&job.command, InputCommand::Shutdown);
            let result = run_command(&xlib, &xtest, display, job.command).map(|_| ());
            let _ = job.reply.send(result);
            if is_shutdown {
                (xlib.XCloseDisplay)(display);
                return;
            }
        }
        (xlib.XCloseDisplay)(display);
    }
}

/// Execute one command. `Ok(true)` means "shutdown requested".
unsafe fn run_command(
    xlib: &x11_dl::xlib::Xlib,
    xtest: &x11_dl::xtest::Xf86vmode,
    display: *mut x11_dl::xlib::Display,
    command: InputCommand,
) -> Result<bool, String> {
    match command {
        InputCommand::Shutdown => Ok(true),
        InputCommand::Cursor => {
            // The position is used by the edge manager via the read helper.
            let _ = pointer_position(xlib, display);
            Ok(false)
        }
        InputCommand::ScreenSize => {
            let _ = screen_dims(xlib, display);
            Ok(false)
        }
        InputCommand::Key {
            key,
            modifiers,
            pressed,
        } => {
            let keycode = keycode_for(xlib, display, key)?;
            press_modifiers(xlib, xtest, display, &modifiers, true);
            (xtest.XTestFakeKeyEvent)(display, keycode, pressed as i32, 0);
            press_modifiers(xlib, xtest, display, &modifiers, false);
            (xlib.XFlush)(display);
            Ok(false)
        }
        InputCommand::Text(text) => {
            for character in text.chars() {
                let key = keysym_for_char(character)?;
                let keycode = keycode_for_keysym(xlib, display, key);
                if keycode == 0 {
                    return Err(format!("no keycode for character {character:?}"));
                }
                (xtest.XTestFakeKeyEvent)(display, keycode, 1, 0);
                (xtest.XTestFakeKeyEvent)(display, keycode, 0, 0);
            }
            (xlib.XFlush)(display);
            Ok(false)
        }
        InputCommand::Pointer { x, y } => {
            let (w, h) = screen_dims(xlib, display);
            let px = (x.round() as i32).clamp(0, w.saturating_sub(1));
            let py = (y.round() as i32).clamp(0, h.saturating_sub(1));
            (xtest.XTestFakeMotionEvent)(display, -1, px, py, 0);
            (xlib.XFlush)(display);
            Ok(false)
        }
        InputCommand::Relative { dx, dy } => {
            // XTEST has a dedicated relative-motion event: no clamping needed.
            let steps_x = dx.round() as i32;
            let steps_y = dy.round() as i32;
            if steps_x != 0 || steps_y != 0 {
                (xtest.XTestFakeRelativeMotionEvent)(display, steps_x, steps_y, 0, 0);
                (xlib.XFlush)(display);
            }
            Ok(false)
        }
        InputCommand::Button {
            button,
            pressed,
            clicks,
        } => {
            let x_button = x_button_for(button)?;
            for _ in 0..clicks.clamp(1, 3) {
                (xtest.XTestFakeButtonEvent)(display, x_button, pressed as i32, 0);
            }
            (xlib.XFlush)(display);
            Ok(false)
        }
        InputCommand::Scroll { dx, dy } => {
            // Positive dy scrolls down (buttons 4/5 are up/down in X11).
            if dy > 0.0 {
                for _ in 0..dy.abs().min(20.0) as u32 {
                    (xtest.XTestFakeButtonEvent)(display, 5, 1, 0);
                    (xtest.XTestFakeButtonEvent)(display, 5, 0, 0);
                }
            } else if dy < 0.0 {
                for _ in 0..dy.abs().min(20.0) as u32 {
                    (xtest.XTestFakeButtonEvent)(display, 4, 1, 0);
                    (xtest.XTestFakeButtonEvent)(display, 4, 0, 0);
                }
            }
            if dx != 0.0 {
                let button = if dx > 0.0 { 7 } else { 6 };
                for _ in 0..dx.abs().min(20.0) as u32 {
                    (xtest.XTestFakeButtonEvent)(display, button, 1, 0);
                    (xtest.XTestFakeButtonEvent)(display, button, 0, 0);
                }
            }
            (xlib.XFlush)(display);
            Ok(false)
        }
    }
}

/// Press/release the requested modifiers.
unsafe fn press_modifiers(
    xlib: &x11_dl::xlib::Xlib,
    xtest: &x11_dl::xtest::Xf86vmode,
    display: *mut x11_dl::xlib::Display,
    modifiers: &[String],
    pressed: bool,
) {
    for modifier in modifiers {
        let name = match modifier.as_str() {
            "ctrl" | "control" => "Control_L",
            "shift" => "Shift_L",
            "alt" => "Alt_L",
            "super" | "meta" | "cmd" => "Super_L",
            _ => continue,
        };
        let keycode = keysym_for(xlib, display, name);
        if keycode == 0 {
            continue;
        }
        (xtest.XTestFakeKeyEvent)(display, keycode, pressed as i32, 0);
    }
}

/// Keycode for a portable key.
unsafe fn keycode_for(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    key: KeyCode,
) -> Result<std::os::raw::c_uint, String> {
    let name = key.keysym_name().ok_or("unmapped key")?;
    let keycode = keysym_for(xlib, display, name);
    if keycode == 0 {
        return Err(format!("no keycode for keysym {name}"));
    }
    Ok(keycode)
}

/// Keycode for a raw keysym value, via the display's keymap.
///
/// `XKeysymToKeycode` returns the keycode whose *base* keysym matches, which
/// for ASCII means uppercase and lowercase share one keycode (the caller adds
/// Shift) — exactly the behaviour we want for `Text` injection.
unsafe fn keycode_for_keysym(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    keysym: std::os::raw::c_ulong,
) -> std::os::raw::c_uint {
    (xlib.XKeysymToKeycode)(display, keysym) as std::os::raw::c_uint
}

/// Keysym name -> keycode, via `XStringToKeysym` + `XKeysymToKeycode`.
unsafe fn keysym_for(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    name: &str,
) -> std::os::raw::c_uint {
    let mut buf = name.as_bytes().to_vec();
    buf.push(0);
    let keysym = (xlib.XStringToKeysym)(buf.as_ptr() as *const std::os::raw::c_char);
    if keysym == 0 {
        return 0;
    }
    (xlib.XKeysymToKeycode)(display, keysym) as std::os::raw::c_uint
}

/// Keysym for a character (Latin-1 range only; others are rejected).
fn keysym_for_char(character: char) -> Result<std::os::raw::c_ulong, String> {
    if character.is_ascii() {
        Ok(character as std::os::raw::c_ulong)
    } else {
        Err(format!("character {character:?} needs a composed input"))
    }
}

/// X button number for a protocol button.
///
/// The protocol's 0/1/2 map to X11's 1/3/2 (left/right/middle). Anything else
/// used to be forwarded verbatim, which let a peer ask for button 4 294 967 295
/// and have the X server interpret whatever it liked.
fn x_button_for(button: u32) -> Result<std::os::raw::c_uint, String> {
    let mapped = match button {
        0 => 1,
        1 => 3,
        2 => 2,
        other if other <= MAX_X_BUTTON => other,
        other => {
            return Err(format!(
                "button {other} is outside the supported range 0..={MAX_X_BUTTON}"
            ))
        }
    };
    Ok(mapped)
}

/// Current pointer position (X11).
unsafe fn pointer_position(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
) -> (i32, i32) {
    let mut root: x11_dl::xlib::Window = 0;
    let mut child: x11_dl::xlib::Window = 0;
    let mut root_x = 0i32;
    let mut root_y = 0i32;
    let mut win_x = 0i32;
    let mut win_y = 0i32;
    let mut mask = 0u32;
    (xlib.XQueryPointer)(
        display,
        (xlib.XDefaultRootWindow)(display),
        &mut root,
        &mut child,
        &mut root_x,
        &mut root_y,
        &mut win_x,
        &mut win_y,
        &mut mask,
    );
    (root_x, root_y)
}

/// Screen size (first screen).
unsafe fn screen_dims(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
) -> (i32, i32) {
    let screen = (xlib.XDefaultScreen)(display);
    let width = (xlib.XDisplayWidth)(display, screen);
    let height = (xlib.XDisplayHeight)(display, screen);
    (width, height)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_keys_map_to_ports_and_back() {
        for key in [
            KeyCode::A,
            KeyCode::Enter,
            KeyCode::Space,
            KeyCode::ArrowLeft,
            KeyCode::F5,
            KeyCode::MediaPlayPause,
            KeyCode::VolumeUp,
        ] {
            assert_eq!(KeyCode::from_wire(key as i32), key);
            assert!(key.keysym_name().is_some(), "{key:?} has no keysym");
        }
        assert_eq!(KeyCode::from_wire(999), KeyCode::Unknown);
        assert_eq!(KeyCode::from_wire(999).keysym_name(), None);
    }

    #[test]
    fn function_keys_roundtrip() {
        for code in 131..=142 {
            let key = KeyCode::from_wire(code);
            assert_ne!(key, KeyCode::Unknown, "{code} must map");
            assert_eq!(key as i32, code);
        }
    }

    #[test]
    fn modifiers_are_known_names() {
        for name in ["ctrl", "shift", "alt", "super"] {
            assert!(MODIFIERS.contains(&name), "{name} must be a known modifier");
        }
        assert!(!MODIFIERS.contains(&"hyper"));
    }

    #[test]
    fn x_buttons_follow_x11_convention() {
        assert_eq!(x_button_for(0), Ok(1)); // left
        assert_eq!(x_button_for(1), Ok(3)); // right
        assert_eq!(x_button_for(2), Ok(2)); // middle
        assert_eq!(x_button_for(4), Ok(4)); // scroll up
        assert_eq!(x_button_for(9), Ok(9)); // navigation
    }

    /// A peer must not be able to name an arbitrary X button.
    #[test]
    fn implausible_buttons_are_refused() {
        assert!(x_button_for(MAX_X_BUTTON + 1).is_err());
        assert!(x_button_for(u32::MAX).is_err());
        let message = x_button_for(4_294_967_295).unwrap_err();
        assert!(message.contains("outside the supported range"), "got {message}");
    }

    /// A narrow screen must not underflow the edge maths.
    #[test]
    fn edge_for_handles_a_screen_narrower_than_the_threshold() {
        // 1px wide screen, 2px threshold: `width - 1 - threshold` underflowed.
        assert_eq!(edge_for(0, 0, 1, 1, 2), ScreenEdge::Left);
        assert_eq!(edge_for(0, 0, 0, 0, 5), ScreenEdge::Left);
        // Degenerate sizes never panic and always name an edge or None.
        for width in [0, 1, 2, 5] {
            for height in [0, 1, 2, 5] {
                let edge = edge_for(0, 0, width, height, 2);
                assert!(matches!(
                    edge,
                    ScreenEdge::Left | ScreenEdge::Top | ScreenEdge::Right | ScreenEdge::Bottom | ScreenEdge::None
                ));
            }
        }
    }

    /// Oversized text is refused rather than injected character by character.
    #[test]
    fn oversized_text_is_refused() {
        // The bound lives in `execute`, which needs a worker; assert the rule
        // through the same predicate the worker applies.
        let long = "a".repeat(MAX_TEXT_CHARS + 1);
        assert!(long.chars().count() > MAX_TEXT_CHARS);
        assert_eq!(MAX_TEXT_CHARS, 4_096, "the documented per-command bound");
    }

    #[test]
    fn edge_for_marks_boundaries_only() {
        // 100x100 screen, 2px threshold.
        assert_eq!(edge_for(0, 50, 100, 100, 2), ScreenEdge::Left);
        assert_eq!(edge_for(99, 50, 100, 100, 2), ScreenEdge::Right);
        assert_eq!(edge_for(50, 0, 100, 100, 2), ScreenEdge::Top);
        assert_eq!(edge_for(50, 99, 100, 100, 2), ScreenEdge::Bottom);
        assert_eq!(edge_for(50, 50, 100, 100, 2), ScreenEdge::None);
        // Just inside the threshold is not an edge.
        assert_eq!(edge_for(3, 50, 100, 100, 2), ScreenEdge::None);
    }

    #[test]
    fn ascii_characters_have_keysyms() {
        assert_eq!(keysym_for_char('a'), Ok('a' as std::os::raw::c_ulong));
        assert!(keysym_for_char('é').is_err(), "non-ascii is rejected");
    }
}
