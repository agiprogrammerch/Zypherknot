//! `zkd` — Zypherknot Linux host daemon.
//!
//! M0.7: identity + device store + mDNS announce + TLS listener (pairing) +
//! local UDS API for the `zypherknot` CLI. Feature services arrive per the
//! blueprint milestones; `docs/MEMORY_BUDGET.md` stays the invariant.

use std::process::ExitCode;

use zkd::config;
use zkd::hostcaps;
use zkd::supervisor;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--version" || a == "version") {
        println!("zkd {} (protocol {})", env!("CARGO_PKG_VERSION"), zk_core::PROTOCOL_VERSION);
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--help" || a == "help") {
        print_usage();
        return ExitCode::SUCCESS;
    }

    let port = args
        .iter()
        .position(|a| a == "--port")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse::<u16>().ok());
    let verbose = args.iter().any(|a| a == "-v" || a == "--verbose");
    let data_port = args
        .iter()
        .position(|a| a == "--data-port")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse::<u16>().ok());
    let config = config::Config::resolve(port, data_port);

    if verbose {
        eprintln!("zkd: config = {config:?}");
        eprintln!("zkd: caps = {}", hostcaps::describe(0));
    }

    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("zkd: cannot start runtime: {e}");
            return ExitCode::FAILURE;
        }
    };

    runtime.block_on(async move {
        match supervisor::Supervisor::bootstrap(config) {
            Ok(supervisor) => match supervisor.run().await {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("zkd: {e}");
                    ExitCode::FAILURE
                }
            },
            Err(e) => {
                eprintln!("zkd: bootstrap failed: {e}");
                ExitCode::FAILURE
            }
        }
    })
}

fn print_usage() {
    println!(
        "zkd — Zypherknot host daemon

USAGE:
    zkd [--port <47891>] [--data-port <47892>] [-v|--verbose]

OPTIONS:
    --port <port>    control-plane listen port (env ZKD_PORT)
    --data-port <p>  file data-plane port (env ZKD_DATA_PORT)
    -v, --verbose    log config and capabilities at startup
        version      print version and exit
        help         print this message

Environment: ZKD_NAME (device name), ZKD_PORT (port), XDG_STATE_HOME.
State lives in $XDG_STATE_HOME/zypherknot (default ~/.local/state/zypherknot).
"
    );
}