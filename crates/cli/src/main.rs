//! `zypherknot` — user-facing CLI. Talks to `zkd` over a Unix domain socket
//! (`$XDG_RUNTIME_DIR`/state dir), one JSON object per line.
//!
//! Blocking std client on purpose: small, fast, no runtime (see client.rs).

mod format;

use std::process::ExitCode;

/// Print a line, tolerating a closed stdout (`| head` used to panic).
fn out(line: impl std::fmt::Display) {
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

/// Same, on stderr.
fn eout(line: impl std::fmt::Display) {
    use std::io::Write;
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{line}");
    let _ = stderr.flush();
}

use serde_json::{json, Value};
use zk_core::client;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eout(format!("zypherknot: {e}"));
            ExitCode::from(1)
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some(first) = args.first() else {
        out(usage());
        return Ok(());
    };

    match first.as_str() {
        "help" | "--help" | "-h" => {
            out(usage());
            Ok(())
        }
        "version" | "--version" => {
            out(format!("zypherknot {} (protocol {})", env!("CARGO_PKG_VERSION"), zk_core::PROTOCOL_VERSION));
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
        "notify" => {
            // zypherknot notify <title> <body...> — posts to the desktop.
            let rest: Vec<String> = args
                .iter()
                .skip(1)
                .filter(|a| !a.starts_with('-'))
                .cloned()
                .collect();
            if rest.is_empty() {
                return Err("notify needs a title: zypherknot notify <title> [body...]".into());
            }
            let title = rest[0].clone();
            let body = rest[1..].join(" ");
            let response = client::call(&json!({"cmd": "notify", "title": title, "body": body}))
                .map_err(|e| e.to_string())?;
            match response["notification_id"].as_u64() {
                Some(id) => out(format!("posted (desktop id {id})")),
                None => println!("not posted: {}", response["error"].as_str().unwrap_or("?")),
            }
            Ok(())
        }
        "clip" => clip_command(args),
        "send" => {
            // zypherknot send <path> [--device <fingerprint>]
            let positional: Vec<String> = args
                .iter()
                .skip(1)
                .filter(|a| !a.starts_with('-'))
                .cloned()
                .collect();
            let Some(path) = positional.first().cloned() else {
                return Err("send needs a path: zypherknot send <path> [--device <fp>]".into());
            };
            let fingerprint = flag_value(args, "--device").unwrap_or_default();
            let response = client::call(&json!({
                "cmd": "send",
                "path": path,
                "fingerprint": fingerprint,
            }))
            .map_err(|e| e.to_string())?;
            match response["transfer_id"].as_str() {
                Some(id) => println!(
                    "offered {path} ({size} B) as {id} — waiting for the device to pull",
                    size = response.get("size").and_then(Value::as_u64).unwrap_or(0),
                ),
                None => {
                    return Err(response["error"]
                        .as_str()
                        .unwrap_or("send failed")
                        .to_string())
                }
            }
            Ok(())
        }
        "url" => {
            // zypherknot url <link> — hand the page to paired devices.
            let rest: Vec<String> = args
                .iter()
                .skip(1)
                .filter(|a| !a.starts_with('-'))
                .cloned()
                .collect();
            let Some(url) = rest.first().cloned() else {
                return Err("url needs a link: zypherknot url <http(s)://...>".into());
            };
            let fingerprint = flag_value(args, "--device").unwrap_or_default();
            let response = client::call(&json!({"cmd": "url", "url": url, "fingerprint": fingerprint}))
                .map_err(|e| e.to_string())?;
            match response["ok"].as_bool() {
                Some(true) => {
                    println!("handed to {} device(s)", response["delivered_to"].as_u64().unwrap_or(0))
                }
                _ => return Err(response["error"].as_str().unwrap_or("url handoff failed").into()),
            }
            Ok(())
        }
        cmd @ ("key" | "type" | "click" | "scroll" | "move") => {
            // zypherknot key <code> [--mods ctrl,shift] | type <text> | click
            // | scroll <n> | move <x> <y> [--relative]
            let positional: Vec<String> = args
                .iter()
                .skip(1)
                .filter(|a| !a.starts_with('-'))
                .cloned()
                .collect();
            let action = cmd.to_string();
            let mut request_args = serde_json::Map::new();
            match action.as_str() {
                "key" => {
                    let code = positional
                        .first()
                        .and_then(|v| v.parse::<i64>().ok())
                        .ok_or("key needs a numeric keycode")?;
                    request_args.insert("key".into(), json!(code));
                    if let Some(mods) = flag_value(args, "--mods") {
                        let list: Vec<String> =
                            mods.split(',').map(|m| m.trim().to_string()).collect();
                        request_args.insert("modifiers".into(), json!(list));
                    }
                }
                "type" => {
                    let text = positional.join(" ");
                    if text.is_empty() {
                        return Err("type needs text".into());
                    }
                    request_args.insert("text".into(), json!(text));
                }
                "click" => {
                    let button = positional
                        .first()
                        .and_then(|v| v.parse::<u32>().ok())
                        .unwrap_or(0);
                    request_args.insert("button".into(), json!(button));
                }
                "scroll" => {
                    let steps = positional
                        .first()
                        .and_then(|v| v.parse::<f64>().ok())
                        .unwrap_or(-3.0);
                    request_args.insert("dy".into(), json!(steps));
                }
                "move" => {
                    let x = positional.first().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
                    let y = positional.get(1).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
                    request_args.insert("x".into(), json!(x));
                    request_args.insert("y".into(), json!(y));
                    if args.iter().any(|a| a == "--relative") {
                        request_args.insert("mode".into(), json!("relative"));
                    }
                }
                _ => {}
            }
            let response = client::call(&json!({"cmd": "input", "action": action, "args": request_args}))
                .map_err(|e| e.to_string())?;
            match response["ok"].as_bool() {
                Some(true) => println!("injected via {}", response["backend"].as_str().unwrap_or("?")),
                _ => return Err(response["error"].as_str().unwrap_or("injection failed").into()),
            }
            Ok(())
        }
        "power" => {
            // zypherknot power <off|reboot|sleep|hibernate|lock|suspend-then-hibernate> [--now]
            let positional: Vec<String> = args
                .iter()
                .skip(1)
                .filter(|a| !a.starts_with('-'))
                .cloned()
                .collect();
            let Some(name) = positional.first().cloned() else {
                return Err(
                    "power needs an action: off|reboot|sleep|hibernate|lock|suspend-then-hibernate"
                        .into(),
                );
            };
            if !args.iter().any(|a| a == "--now") {
                println!(
                    "would: {name} this PC (add --now to execute; the phone path requires an explicit confirm)"
                );
                return Ok(());
            }
            let response = client::call(&json!({"cmd": "power", "action": name}))
                .map_err(|e| e.to_string())?;
            match response["ok"].as_bool() {
                Some(true) => println!("accepted: {}", response["message"].as_str().unwrap_or("ok")),
                _ => return Err(response["error"].as_str().unwrap_or("power action failed").into()),
            }
            Ok(())
        }
        "media" => {
            let action = args
                .iter()
                .skip(1)
                .find(|a| !a.starts_with('-'))
                .cloned()
                .ok_or("media needs play-pause|next|previous|stop")?;
            let response = client::call(&json!({"cmd": "media", "action": action}))
                .map_err(|e| e.to_string())?;
            match response["ok"].as_bool() {
                Some(true) => out(format!("media: {action}")),
                _ => return Err(response["error"].as_str().unwrap_or("media failed").into()),
            }
            Ok(())
        }
        "players" => {
            let response = client::call(&json!({"cmd": "players"})).map_err(|e| e.to_string())?;
            match response["players"].as_array() {
                Some(list) if !list.is_empty() => {
                    for p in list {
                        out(format!(
                            "  {}{}",
                            p["identity"].as_str().unwrap_or("?"),
                            if p["playing"].as_bool().unwrap_or(false) { " (playing)" } else { "" }
                        ));
                    }
                }
                _ => out("no MPRIS players running"),
            }
            Ok(())
        }
        "volume" => {
            let percent = flag_value(args, "--percent")
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(50);
            let response = client::call(&json!({"cmd": "volume", "percent": percent}))
                .map_err(|e| e.to_string())?;
            match response["ok"].as_bool() {
                Some(true) => out(format!("volume set to {percent}%")),
                _ => return Err(response["error"].as_str().unwrap_or("volume failed").into()),
            }
            Ok(())
        }
        "calls" => {
            let response = client::call(&json!({"cmd": "calls"})).map_err(|e| e.to_string())?;
            match response["calls"].as_array() {
                Some(list) if !list.is_empty() => {
                    for c in list {
                        out(format!(
                            "  {} — {}",
                            c["device"].as_str().unwrap_or("?"),
                            c["state"].as_str().unwrap_or("?")
                        ));
                    }
                }
                _ => out("no active calls"),
            }
            Ok(())
        }
        "foreground" => {
            let response = client::call(&json!({"cmd": "foreground"})).map_err(|e| e.to_string())?;
            match response["ok"].as_bool() {
                Some(true) => {
                    out(format!(
                        "app: {} ({})",
                        response["app_id"].as_str().unwrap_or("?"),
                        response["title"].as_str().unwrap_or("")
                    ));
                    if let Some(list) = response["buttons"].as_array() {
                        for b in list {
                            out(format!("  · {} [{}]", b["label"].as_str().unwrap_or("?"), b["key"].as_i64().unwrap_or(0)));
                        }
                    }
                }
                _ => return Err(response["error"].as_str().unwrap_or("no foreground app").into()),
            }
            Ok(())
        }
        "procs" => {
            let response = client::call(&json!({"cmd": "procs"})).map_err(|e| e.to_string())?;
            out(format!("{} processes", response["total"].as_u64().unwrap_or(0)));
            if let Some(list) = response["processes"].as_array() {
                for p in list.iter().take(40) {
                    out(format!(
                        "  {:>7}  {}",
                        p["pid"].as_u64().unwrap_or(0),
                        p["name"].as_str().unwrap_or("?")
                    ));
                }
            }
            Ok(())
        }
        "kill" => {
            let pid = flag_value(args, "--pid").ok_or("kill needs --pid <n>")?;
            let force = args.iter().any(|a| a == "--force" || a == "-9");
            let response = client::call(&json!({"cmd": "kill", "pid": pid.parse::<u64>().unwrap_or(0), "force": force}))
                .map_err(|e| e.to_string())?;
            match response["ok"].as_bool() {
                Some(true) => out(format!("signalled pid {pid}")),
                _ => return Err(response["error"].as_str().unwrap_or("kill failed").into()),
            }
            Ok(())
        }
        "browse" => {
            let path = args
                .iter()
                .skip(1)
                .find(|a| !a.starts_with('-'))
                .cloned()
                .unwrap_or_default();
            let response = client::call(&json!({"cmd": "browse", "path": path})).map_err(|e| e.to_string())?;
            if let Some(list) = response["entries"].as_array() {
                for e in list {
                    out(format!(
                        "  {}{}",
                        if e["is_dir"].as_bool().unwrap_or(false) { "d " } else { "  " },
                        e["name"].as_str().unwrap_or("?")
                    ));
                }
            } else {
                return Err(response["error"].as_str().unwrap_or("browse failed").into());
            }
            Ok(())
        }
        "transfers" => {
            let response =
                client::call(&json!({"cmd": "transfers"})).map_err(|e| e.to_string())?;
            let list = response["transfers"].as_array();
            match list {
                Some(list) if !list.is_empty() => {
                    for t in list {
                        println!(
                            "  {} {:<8} {:>3}%  {} ({})",
                            t["id"].as_str().unwrap_or("?"),
                            t["direction"].as_str().unwrap_or("?"),
                            t["percent"].as_u64().unwrap_or(0),
                            t["name"].as_str().unwrap_or("?"),
                            t["size"].as_u64().unwrap_or(0),
                        );
                    }
                }
                _ => out(format!("no live transfers")),
            }
            Ok(())
        }
        "battery" => {
            let response =
                client::call(&json!({"cmd": "battery"})).map_err(|e| e.to_string())?;
            let host = &response["host"];
            if host.is_null() {
                out(format!("host battery: (desktop, no battery)"));
            } else if let Some(battery) = host.as_object() {
                let level = battery.get("level_percent").and_then(Value::as_i64).unwrap_or(0);
                let charging = battery.get("charging").and_then(Value::as_bool).unwrap_or(false);
                let temp = battery.get("temperature_c").and_then(Value::as_i64).unwrap_or(0);
                println!(
                    "host battery: {level}%{}{}",
                    if charging { " (charging)" } else { "" },
                    if temp != 0 { format!(" · {temp}°C") } else { String::new() }
                );
            }
            if let Some(devices) = response["devices"].as_array() {
                if devices.is_empty() {
                    out(format!("devices: none connected"));
                } else {
                    out(format!("devices:"));
                    for device in devices {
                        let name = device["name"].as_str().unwrap_or("?");
                        match device["battery"].as_object() {
                            Some(b) => {
                                let level = b.get("level_percent").and_then(Value::as_i64).unwrap_or(0);
                                let charging = b.get("charging").and_then(Value::as_bool).unwrap_or(false);
                                println!(
                                    "  · {name}: {level}%{}",
                                    if charging { " (charging)" } else { "" }
                                );
                            }
                            None => out(format!("  · {name}: (no report yet)")),
                        }
                    }
                }
            }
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
    out(format!("{text}"));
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

/// Value of a `--flag value` pair.
fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// `zypherknot clip send <text...>` | `zypherknot clip history` (M1).
///
/// `send` puts text on the host clipboard (and pushes it to paired devices);
/// `history` shows the recent clipboard entries.
fn clip_command(args: &[String]) -> Result<(), String> {
    let action = args
        .iter()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .map(String::as_str);

    match action {
        Some("send") | Some("set") => {
            let text: Vec<String> = args
                .iter()
                .skip(2)
                .filter(|a| !a.starts_with('-'))
                .cloned()
                .collect();
            if text.is_empty() {
                return Err("clip send needs text: zypherknot clip send <text...>".into());
            }
            let text = text.join(" ");
            let response = client::call(&json!({"cmd": "clip", "action": "set", "text": text}))
                .map_err(|e| e.to_string())?;
            println!("clipboard set (rev {})", response["revision"].as_u64().unwrap_or(0));
            Ok(())
        }
        Some("history") => {
            let response =
                client::call(&json!({"cmd": "clip", "action": "history"})).map_err(|e| e.to_string())?;
            let backend = response["backend"].as_str().unwrap_or("?");
            let connected = response["connected_devices"].as_u64().unwrap_or(0);
            out(format!("clipboard backend: {backend} · connected devices: {connected}"));
            match response["entries"].as_array() {
                Some(list) if !list.is_empty() => {
                    for entry in list.iter().rev().take(10) {
                        println!(
                            "  rev {:<6} {:<8} {}",
                            entry["revision"].as_u64().unwrap_or(0),
                            entry["kind"].as_str().unwrap_or("?"),
                            "…"
                        );
                    }
                }
                _ => out(format!("  (empty)")),
            }
            Ok(())
        }
        _ => Err(
            "clip needs an action:\n  zypherknot clip send <text...>\n  zypherknot clip history"
                .into(),
        ),
    }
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
    clip                   Host clipboard: `clip send <text>` / `clip history`
    send <path>            Offer a host file to a paired device (F3)
    transfers              List live file transfers
    url <link>             Hand a web page to paired devices (F4)
    key <code>             Inject a key (--mods ctrl,shift)
    type <text>            Type text on the host
    click [button]         Click (0=left 1=right 2=middle)
    scroll <steps>         Scroll (negative = up)
    move <x> <y>           Move the pointer (--relative for a trackpad)
    power <action>         Host power: off|reboot|sleep|hibernate|lock [--now]
    calls                  Active calls across devices (F10)
    media <action>         Media: play-pause|next|previous|stop (F17)
    players                List MPRIS players
    volume --percent <n>  Set host volume
    foreground             Foreground app + context buttons (F7)
    procs                  List host processes (F9)
    kill --pid <n>         Terminate a host process [--force]
    browse [path]          Browse the upload directory (F9)
    battery                Battery dashboard (host + connected devices)
    notify                 Post a desktop notification: `notify <title> [body]`
    version                Print version and protocol info
    help                   Show this message

Any command accepts --json to print the daemon's raw response.
The daemon is started by: systemctl --user start zypherknotd"
        .to_string()
}