//! `zkd` — Zypherknot Linux host daemon.
//!
//! M0 status: skeleton only. Prints banner + platform and exits; later
//! milestones replace the body with the module supervisor (always-on,
//! headless, no UI dependency — see docs/MEMORY_BUDGET.md).

use std::process::ExitCode;

fn main() -> ExitCode {
    println!(
        "zkd {} (linux-host, protocol {})",
        env!("CARGO_PKG_VERSION"),
        zk_core::PROTOCOL_VERSION
    );
    // TODO(M0.4): mDNS announce + caps exchange
    ExitCode::SUCCESS
}