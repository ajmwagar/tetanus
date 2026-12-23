//! Tetanus temp-access agent, first proof slice.
//!
//! Local proof only: banner, pairing code, typed-YES consent,
//! inventory JSON, vanish receipt with temp-key wipe. No network
//! connection is made in this slice; iroh dial-out is the next
//! wiring step (feature `iroh`, skeleton in the library).

use std::io::{BufRead, Write};
use tetanus::{
    consent_banner, consent_granted, end_session, inventory, now_unix, pairing_code,
    AuditLog, DeviceKey, Ending, Scope, Session, DEFAULT_IDLE_SECS, DEFAULT_TTL_SECS,
};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "tetanus — visible temporary-access agent (proof slice)\n\
             Usage: tetanus [--inventory]\n\
             Shows a consent banner and pairing code, requires typed YES,\n\
             prints read-only inventory JSON, then vanishes (temp key wiped).\n\
             No network connection is made in this slice."
        );
        return;
    }

    let device = DeviceKey::generate();
    let code = pairing_code();
    let scopes = Scope::defaults();
    let mut audit = AuditLog::new();
    let _ = audit.record(
        "session.proposed",
        serde_json::json!({
            "pairing_code": code,
            "desktop": "personal",
            "device_pubkey": device.public_hex(),
            "scopes": scopes.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
        }),
    );

    println!(
        "{}",
        consent_banner(&code, "personal", &scopes, DEFAULT_TTL_SECS)
    );
    print!("> ");
    let _ = std::io::stdout().flush();

    let mut line = String::new();
    let stdin = std::io::stdin();
    if stdin.lock().read_line(&mut line).is_err() || !consent_granted(&line) {
        let _ = audit.record("consent.refused", serde_json::json!({}));
        let receipt = end_session(Ending::Vanished, device, &mut audit);
        eprintln!("Consent not given. Nothing ran, nothing installed.");
        println!("{}", serde_json::to_string_pretty(&receipt).unwrap());
        std::process::exit(2);
    }

    let now = now_unix();
    let _session = Session::new(now, DEFAULT_TTL_SECS, DEFAULT_IDLE_SECS);
    let inv = inventory();
    let _ = audit.record(
        "inventory.collected",
        serde_json::json!({"hostname": inv.hostname, "os": inv.os}),
    );
    println!("{}", serde_json::to_string_pretty(&inv).unwrap());

    let receipt = end_session(Ending::Vanished, device, &mut audit);
    println!("{}", serde_json::to_string_pretty(&receipt).unwrap());
    eprintln!("Session ended: vanished, temp key wiped.");
}
