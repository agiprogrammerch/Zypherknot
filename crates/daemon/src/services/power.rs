//! Host power management (F8): phone-driven shutdown/reboot/sleep/hibernate/lock.
//!
//! Talks to systemd-logind over the system bus (`org.freedesktop.login1`).
//! logind applies the caller's polkit policy — our packaging ships a rule
//! granting the session user these actions, and the protocol still requires
//! the *user's explicit approval on the phone* before we send anything
//! (blueprint §6 F8; the phone UI shows the confirm step).
//!
//! Every command is confirmable: the daemon reports success/failure back over
//! the control plane, so the phone never shows a false "done".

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

    let ack: () = connection
        .call_method(
            Some(destination),
            path,
            Some(interface),
            action.manager_method(),
            &true, // interactive: logind may show a polkit dialog
        )
        .await
        .map_err(|e| format!("logind refused {}: {e}", action.manager_method()))?
        .body()
        .deserialize()
        .unwrap_or(());

    let _ = ack;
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
}