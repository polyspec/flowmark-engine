//! `flowmark-sidecar`: `flowmark sidecar` as its own executable, for a host that starts a sidecar without
//! arguments.

use std::process::ExitCode;

fn main() -> ExitCode {
    match flowmark::sidecar::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}", serde_json::json!({ "error": e.to_json() }));
            ExitCode::from(e.exit_code() as u8)
        }
    }
}
