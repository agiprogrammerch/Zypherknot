//! Codegen: compiles `proto/control.proto` into Rust types via prost-build
//! (bundles protoc; override with a `PROTOC` env var pointing at a system
//! protoc if the bundled binary can't run on a given platform).

use std::path::Path;
use std::process::Command;

fn compile() -> Result<(), String> {
    let proto = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../proto/control.proto");
    let proto_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../proto");

    let mut config = prost_build::Config::new();
    // `bytes` fields map to prost::alloc::bytes::Bytes? No: to Vec<u8> in
    // std builds — fine, frames are bounded and media is out-of-band anyway.
    config.bytes(["."]);
    config.compile_well_known_types();

    if let Some(protoc) = protoc_override() {
        config.protoc_executable(protoc);
    }
    config
        .compile_protos(&[proto], &[proto_dir])
        .map_err(|e| e.to_string())
}

fn protoc_override() -> Option<std::path::PathBuf> {
    // Runtime env (not option_env!) so `PROTOC=... cargo build` also works.
    std::env::var_os("PROTOC")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
}

fn main() {
    println!("cargo:rerun-if-changed=../../proto/control.proto");

    if let Err(err) = compile() {
        // Give one clear, actionable error instead of a wall of protoc output.
        let protoc_present = Command::new("protoc")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        panic!(
            "prost codegen failed: {err}\n\
             protoc was not usable by prost-build.\n\
             Fix: `apt install protobuf-compiler` then `PROTOC=$(which protoc) cargo build`,\n\
             or install a https://github.com/protocolbuffers/protobuf/releases binary.\n\
             (system protoc present on PATH: {protoc_present})"
        );
    }
}