//! `zypherknot` — user-facing CLI. Talks to `zkd` over a Unix domain socket
//! (`$XDG_RUNTIME_DIR/zypherknot.sock`, JSON-lines local API).
//!
//! M0 status: argument skeleton only, zero third-party dependencies.
//! Subcommands land with their features (blueprint §6 / F22).

use std::process::ExitCode;

const USAGE: &str = "\
zypherknot — Zypherknot command-line client

USAGE:
    zypherknot <COMMAND>

COMMANDS:
    version                 Print version and protocol info
    help                    Show this message

(F22 quick actions — devices, clip, send, find, lock, sleep, mirror,
webcam, audio — arrive with their feature modules.)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("version") => {
            println!("zypherknot {}", env!("CARGO_PKG_VERSION"));
            println!("protocol {}", zk_core::PROTOCOL_VERSION);
            ExitCode::SUCCESS
        }
        Some("help") | None => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("zypherknot: unknown command '{other}'\n");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}