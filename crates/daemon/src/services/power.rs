//! Host power management (F8): phone-driven shutdown/reboot/sleep/hibernate/lock.
//!
//! Talks to systemd-logind over the system bus (`org.freedesktop.login1`).
//! logind applies the caller's polkit policy — our packaging ships a rule
//! granting the session user these actions, and the protocol still requires
//! the *user's explicit approval on the phone* before we send anything
//! (blueprint §6 F8; the phone UI shows the confirm step).
//!
//! # The second approval
//!
//! `PowerAction.token` is described in the schema as "correlation token for an
//! explicit second approval", and for a long time it was only logged. That made
//! every paired device able to power the host off on its own. It is now enforced:
//!
//! 1. a `PowerAction` without a valid token is refused (error code 18) and the
//!    host *mints* an approval request — a short code shown on this PC and on
//!    the daemon's notification;
//! 2. the same action re-sent **with that code** is executed, and the request is
//!    consumed (single use, expires, wrong guesses burn it).
//!
//! The local API is unchanged: the user sitting at the machine is the authority
//! on their own host, and the socket is 0600 (`localapi`).

/// A power action requested over the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    /// Power off.
    Off,
    /// Reboot.
    Reboot,
    /// Suspend (sleep).
    Sleep,
    /// Hibernate.
    Hibernate,
    /// Lock the session.
    Lock,
    /// Suspend, then hibernate after the configured delay.
    SleepThenHibernate,
}

impl PowerAction {
    /// From the protocol's enum value (matches proto definition order).
    pub fn from_wire(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::Off),
            1 => Some(Self::Reboot),
            2 => Some(Self::Sleep),
            3 => Some(Self::Hibernate),
            4 => Some(Self::Lock),
            5 => Some(Self::SleepThenHibernate),
            _ => None,
        }
    }

    /// logind Manager method name.
    pub fn manager_method(&self) -> &'static str {
        match self {
            Self::Off => "PowerOff",
            Self::Reboot => "Reboot",
            Self::Sleep => "Suspend",
            Self::Hibernate => "Hibernate",
            Self::SleepThenHibernate => "SuspendThenHibernate",
            // Lock is a Session method, handled separately.
            Self::Lock => "Lock",
        }
    }

    /// True when logind applies this to *all* sessions (interactive flag).
    pub fn is_global(&self) -> bool {
        matches!(self, Self::Lock)
    }
}

/// Result of a power command (mapped back onto the control plane).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PowerOutcome {
    /// The command was accepted by logind.
    Done,
    /// logind refused (polkit, inhibited, unsupported...).
    Refused(String),
}

/// Execute a power action. `Ok(())` means logind accepted it.
///
/// logind lives on the **system** bus (not the session bus — verified live:
/// the session bus returns ServiceUnknown). The polkit rule we ship grants the
/// session user these actions.
pub async fn execute(action: PowerAction) -> Result<(), String> {
    let connection = zbus::Connection::system()
        .await
        .map_err(|e| format!("no system bus: {e}"))?;

    // Logind's Manager object.
    let destination = "org.freedesktop.login1";
    let path = "/org/freedesktop/login1";
    let interface = "org.freedesktop.login1.Manager";

    connection
        .call_method(
            Some(destination),
            path,
            Some(interface),
            action.manager_method(),
            &true, // interactive: logind may show a polkit dialog
        )
        .await
        .map_err(|e| format!("logind refused {}: {e}", action.manager_method()))?;

    Ok(())
}

/// What logind says this host can do (read-only; powers the UI's gray-outs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// Can power off.
    pub can_power_off: bool,
    /// Can reboot.
    pub can_reboot: bool,
    /// Can suspend.
    pub can_suspend: bool,
    /// Can hibernate.
    pub can_hibernate: bool,
}

/// Query logind's capability flags over the session bus.
pub async fn capabilities() -> Result<Capabilities, String> {
    let connection = zbus::Connection::system()
        .await
        .map_err(|e| format!("no system bus: {e}"))?;
    let reply = connection
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.DBus.Properties"),
            "GetAll",
            &"org.freedesktop.login1.Manager",
        )
        .await
        .map_err(|e| format!("logind unreachable: {e}"))?;
    let props: std::collections::HashMap<String, zbus::zvariant::OwnedValue> = reply
        .body()
        .deserialize()
        .map_err(|e| format!("logind properties: {e}"))?;
    let flag = |name: &str| {
        props
            .get(name)
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false)
    };
    Ok(Capabilities {
        can_power_off: flag("CanPowerOff"),
        can_reboot: flag("CanReboot"),
        can_suspend: flag("CanSuspend"),
        can_hibernate: flag("CanHibernate"),
    })
}

/// One-line description for logs and the phone's confirmation UI.
pub fn describe(action: PowerAction) -> String {
    match action {
        PowerAction::Off => "shut down this PC",
        PowerAction::Reboot => "restart this PC",
        PowerAction::Sleep => "put this PC to sleep",
        PowerAction::Hibernate => "hibernate this PC",
        PowerAction::Lock => "lock this PC's session",
        PowerAction::SleepThenHibernate => "suspend, then hibernate this PC",
    }
    .to_string()
}

// ---------------------------------------------------------------------------
// Second approval ("correlation token") for control-plane power requests
// ---------------------------------------------------------------------------

/// How long a minted approval code stays valid.
pub const APPROVAL_TTL: std::time::Duration = std::time::Duration::from_secs(120);

/// Wrong guesses a single approval request tolerates before it is dropped.
pub const APPROVAL_ATTEMPTS: u32 = 5;

/// Digits in an approval code (short enough to read off a screen and type).
const APPROVAL_DIGITS: usize = 6;

/// One outstanding approval request.
#[derive(Debug, Clone)]
pub struct PowerApproval {
    /// The action the code authorises.
    pub action: PowerAction,
    /// The code the peer must present back.
    pub code: String,
    /// Failed attempts so far.
    pub attempts: u32,
    /// When it was minted.
    pub created: std::time::Instant,
}

impl PowerApproval {
    /// Expired? (also true once the attempt budget is spent.)
    pub fn is_spent(&self) -> bool {
        self.created.elapsed() >= APPROVAL_TTL || self.attempts >= APPROVAL_ATTEMPTS
    }
}

/// Outstanding approval requests, one per action.
#[derive(Debug, Default)]
pub struct Approvals {
    pending: std::sync::Mutex<Vec<PowerApproval>>,
}

impl Approvals {
    /// Empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mint (or reuse) an approval request for `action`; returns the code.
    ///
    /// Reuse matters: a phone that re-asks while a request is still outstanding
    /// must see the *same* code, otherwise the human is shown a moving target.
    pub fn request(&self, action: PowerAction) -> String {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|p| !p.is_spent());
        if let Some(existing) = pending.iter().find(|p| p.action == action) {
            return existing.code.clone();
        }
        let code = mint_code();
        pending.push(PowerApproval {
            action,
            code: code.clone(),
            attempts: 0,
            created: std::time::Instant::now(),
        });
        code
    }

    /// Consume a request for `action` whose code is `presented`.
    ///
    /// A wrong code burns one attempt (and eventually the whole request): the
    /// point of the second approval is that guessing it is not free.
    pub fn consume(&self, action: PowerAction, presented: &str) -> Result<(), String> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|p| !p.is_spent());
        let Some(index) = pending.iter().position(|p| p.action == action) else {
            return Err("no outstanding power approval for that action".into());
        };
        let presented = presented.trim();
        if presented.is_empty() {
            return Err("power action needs the approval code shown on this PC".into());
        }
        if !zk_core::entropy::constant_time_eq(
            presented.as_bytes(),
            pending[index].code.as_bytes(),
        ) {
            pending[index].attempts += 1;
            return Err("approval code does not match".into());
        }
        pending.remove(index);
        Ok(())
    }

    /// Outstanding requests (action, code) for the desktop UI/notifications.
    pub fn outstanding(&self) -> Vec<(PowerAction, String)> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|p| !p.is_spent())
            .map(|p| (p.action, p.code.clone()))
            .collect()
    }
}

/// A short numeric code from the OS CSPRNG (not the LCG this file used to seed).
fn mint_code() -> String {
    let digits = zk_core::entropy::random_hex(8);
    let value = u64::from_str_radix(&digits, 16).unwrap_or(0);
    format!("{:0width$}", value % 10u64.pow(APPROVAL_DIGITS as u32), width = APPROVAL_DIGITS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_values_map_to_actions() {
        for (value, expected) in [
            (0, PowerAction::Off),
            (1, PowerAction::Reboot),
            (2, PowerAction::Sleep),
            (3, PowerAction::Hibernate),
            (4, PowerAction::Lock),
            (5, PowerAction::SleepThenHibernate),
        ] {
            assert_eq!(PowerAction::from_wire(value), Some(expected));
            assert_eq!(Some(expected) as Option<PowerAction>, expected.into());
        }
        assert_eq!(PowerAction::from_wire(6), None);
        assert_eq!(PowerAction::from_wire(-1), None);
    }

    #[test]
    fn manager_methods_match_logind() {
        assert_eq!(PowerAction::Off.manager_method(), "PowerOff");
        assert_eq!(PowerAction::Reboot.manager_method(), "Reboot");
        assert_eq!(PowerAction::Sleep.manager_method(), "Suspend");
        assert_eq!(
            PowerAction::SleepThenHibernate.manager_method(),
            "SuspendThenHibernate"
        );
    }

    #[test]
    fn descriptions_are_user_facing() {
        assert_eq!(describe(PowerAction::Off), "shut down this PC");
        assert!(describe(PowerAction::Sleep).contains("sleep"));
        assert!(describe(PowerAction::Lock).contains("lock"));
    }

    /// A power action is refused until the second approval is presented.
    #[test]
    fn a_power_action_needs_the_approval_code() {
        let approvals = Approvals::new();
        assert!(
            approvals.consume(PowerAction::Off, "").is_err(),
            "an action with no token must not execute"
        );
        assert!(
            approvals.consume(PowerAction::Off, "123456").is_err(),
            "no outstanding request means nothing to approve"
        );

        let code = approvals.request(PowerAction::Off);
        assert_eq!(code.len(), APPROVAL_DIGITS);
        assert!(code.chars().all(|c| c.is_ascii_digit()), "got {code}");

        // A wrong guess is refused and burns an attempt.
        let wrong = if code == "000000" { "111111" } else { "000000" };
        assert!(approvals.consume(PowerAction::Off, wrong).is_err());
        // The right code authorises it, exactly once.
        assert!(approvals.consume(PowerAction::Off, &code).is_ok());
        assert!(
            approvals.consume(PowerAction::Off, &code).is_err(),
            "the request is single-use"
        );
    }

    /// Re-asking for the same action shows the same code (no moving target).
    #[test]
    fn requesting_twice_reuses_the_same_code() {
        let approvals = Approvals::new();
        let first = approvals.request(PowerAction::Reboot);
        assert_eq!(approvals.request(PowerAction::Reboot), first);
        // A different action is a separate request.
        assert_ne!(approvals.request(PowerAction::Lock), first);
        assert_eq!(approvals.outstanding().len(), 2);
    }

    /// Brute force is not free: the attempt budget drops the request.
    #[test]
    fn wrong_guesses_eventually_kill_the_request() {
        let approvals = Approvals::new();
        let code = approvals.request(PowerAction::Lock);
        for _ in 0..APPROVAL_ATTEMPTS {
            let wrong = if code == "000000" { "111111" } else { "000000" };
            assert!(approvals.consume(PowerAction::Lock, wrong).is_err());
        }
        assert!(
            approvals.consume(PowerAction::Lock, &code).is_err(),
            "after the attempt budget the request is gone, even with the right code"
        );
        assert!(approvals.outstanding().is_empty());
    }

    /// Minted codes come from the CSPRNG and are not the old LCG sequence.
    #[test]
    fn codes_are_random_not_seeded_from_the_clock() {
        let codes: Vec<String> = (0..32).map(|_| mint_code()).collect();
        let unique: std::collections::HashSet<&String> = codes.iter().collect();
        assert!(unique.len() > 20, "32 minted codes must not repeat: {codes:?}");
    }
}
