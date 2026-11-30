//! `zypherknot` — user-facing CLI. Talks to `zkd` over a Unix domain socket
//! (`$XDG_RUNTIME_DIR`/state dir), one JSON object per line.
//!
//! Blocking std client on purpose: small, fast, no runtime (see client.rs).

mod client;
mod format;

use std::process::ExitCode;

use serde_json::{json, Value};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("zypherknot: {e}");
            ExitCode::from(1)
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some(first) = args.first() else {
        print_usage();
        return Ok(());
    };

    match first.as_str() {
        "help" | "--help" | "-h" => {
            print_usage();
            Ok(())
        }
        "version" | "--version" => {
            println!("zypherknot {} (protocol {})", env!("CARGO_PKG_VERSION"), zk_core::PROTOCOL_VERSION);
            Ok(())
        }
        cmd if args.iter().any(|a| a == "--json" || a == "-j") => call_json(cmd, args),
        cmd @ ("status" | "caps" | "devices" | "pending" | "offer" | "pair") => show(cmd),
        cmd @ ("approve" | "reject" | "revoke") => {
            let fp = require_fp(args)?;
            let response =
                client::call(&json!({"cmd": cmd, "fp": fp})).map_err(|e| e.to_string())?;
            println!("{}", format::acknowledged(&response));
            Ok(())
        }
        other => Err(format!("unknown command '{other}'\n\n{}", usage())),
    }
}

/// Raw JSON mode: print the daemon's answer verbatim.
fn call_json(cmd: &str, args: &[String]) -> Result<(), String> {
    let request = build_request(cmd, args)?;
    let response = client::call(&request).map_err(|e| e.to_string())?;
    println!("{}", serde_json::to_string(&response).map_err(|e| e.to_string())?);
    Ok(())
}

/// Build the JSON request for a command name.
fn build_request(cmd: &str, args: &[String]) -> Result<Value, String> {
    let fp = args
        .iter()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .cloned()
        .unwrap_or_default();
    Ok(match cmd {
        // `pair` is a CLI alias for the daemon's `offer` command.
        "status" | "caps" | "devices" | "pending" | "offer" => json!({"cmd": cmd}),
        "pair" => json!({"cmd": "offer"}),
        "approve" | "reject" | "revoke" => {
            if fp.is_empty() {
                return Err(format!("'{cmd}' needs a fingerprint (see: zypherknot devices)"));
            }
            json!({"cmd": cmd, "fp": fp})
        }
        other => return Err(format!("unknown command '{other}'")),
    })
}

/// Fetch and print a human-formatted response for a no-argument command.
fn show(cmd: &str) -> Result<(), String> {
    // `pair` is a CLI alias for the daemon's `offer` command.
    let request = json!({"cmd": if cmd == "pair" { "offer" } else { cmd }});
    let response = client::call(&request).map_err(|e| e.to_string())?;
    let text = match cmd {
        "offer" | "pair" => format::offer(&response),
        "status" => format::status(&response),
        "caps" => format::caps(&response),
        "devices" => format::devices(&response),
        "pending" => format::pending(&response),
        _ => response.to_string(),
    };
    println!("{text}");
    Ok(())
}

/// Fingerprint argument for approve/reject/revoke.
fn require_fp(args: &[String]) -> Result<&str, String> {
    args.iter()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .map(String::as_str)
        .ok_or_else(|| "this command needs a device fingerprint (see: zypherknot devices)".to_string())
}

fn print_usage() {
    println!("{}", usage());
}

fn usage() -> String {
    "\
zypherknot — Zypherknot command-line client

USAGE:
    zypherknot <COMMAND> [ARGS] [--json]

COMMANDS:
    status                 Daemon, session, and paired-device overview
    caps                   Capability sets (session / announced)
    pair                   Start pairing: prints the zypherknot://pair URI + code
    offer                  Alias of `pair`
    devices                List paired devices
    pending                List pairings awaiting your approval
    approve <fingerprint>  Approve a pending pairing
    reject <fingerprint>   Reject a pending pairing
    revoke <fingerprint>   Revoke a paired device (durable)
    version                Print version and protocol info
    help                   Show this message

Any command accepts --json to print the daemon's raw response.
The daemon is started by: systemctl --user start zypherknotd"
        .to_string()
}