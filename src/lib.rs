//! Tetanus, revived: a visible, scoped, expiring temporary-access agent.
//!
//! The 2018 ancestor (`tetnus`) was a proof-of-concept reverse shell:
//! hardcoded endpoint, unauthenticated connect-back, recursive reconnect.
//! This revival keeps the shape — small Rust binary, dials out — and
//! inverts everything else:
//!
//! * No hardcoded endpoint, no inbound listener, no stealth, no
//!   persistence, no obfuscation. Those roadmap items stay dead.
//! * Visible local consent (typed `YES`) is necessary, never sufficient:
//!   a session also needs a fleet-custodian-signed cert, scoped and
//!   expiring, bound to an ephemeral device keypair generated on the box.
//! * No master secret ships in the binary or on a stick. Signing happens
//!   fleet-side at pairing approval; this code only verifies against a
//!   configured custodian *public* key.
//! * Scopes escalate explicitly. `shell` exists in v1 only behind its
//!   own separate approval, never default, fully command-audited, and
//!   in this slice executable only over the loopback test transport.
//! * Sessions end enroll-or-vanish. Enroll mints a fresh node key; the
//!   temp device key is zeroized and wiped either way, with the wipe
//!   recorded in the audit receipt.
//!
//! Transport in this slice is a trait plus an in-memory loopback.
//! The iroh dial-out module is a feature-flagged skeleton (see
//! [`iroh_transport`]); no live iroh session is claimed yet.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use rand::{Rng, RngCore};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroize;

pub const DEFAULT_TTL_SECS: u64 = 60 * 60;
pub const DEFAULT_IDLE_SECS: u64 = 15 * 60;
pub const MAX_TTL_SECS: u64 = 24 * 60 * 60;

/// Session scopes, least privilege first. Escalation is explicit:
/// a new scope means a new approval and a new cert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    Inventory,
    Catalog,
    FilesPull,
    DesktopControl,
    Shell,
    Enroll,
}

impl Scope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Scope::Inventory => "inventory",
            Scope::Catalog => "catalog",
            Scope::FilesPull => "files.pull",
            Scope::DesktopControl => "desktop.control",
            Scope::Shell => "shell",
            Scope::Enroll => "enroll",
        }
    }
    /// Scopes granted by default at pairing. Shell and enroll are
    /// never default and never implied by other scopes.
    pub fn defaults() -> Vec<Scope> {
        vec![Scope::Inventory, Scope::Catalog]
    }
}

/// Ephemeral device keypair, generated on the box. The private key
/// never leaves; [`DeviceKey::wipe`] zeroizes it at session end.
pub struct DeviceKey {
    signing: SigningKey,
}

impl DeviceKey {
    pub fn generate() -> Self {
        let mut seed = [0u8; 32];
        OsRng.fill_bytes(&mut seed);
        let signing = SigningKey::from_bytes(&seed);
        seed.zeroize();
        Self { signing }
    }
    pub fn public_hex(&self) -> String {
        hex::encode(self.signing.verifying_key().to_bytes())
    }
    /// Prove possession of the device key (countersigned session
    /// request, same shape as the custodian-grant pattern in
    /// soil-gitmyc `fleet_git.rs`).
    pub fn sign(&self, msg: &[u8]) -> String {
        hex::encode(self.signing.sign(msg).to_bytes())
    }
    /// Zeroize the private key. Consumes the key; returns a wipe
    /// receipt fragment for the audit log.
    pub fn wipe(self) -> serde_json::Value {
        let pubkey = self.public_hex();
        let mut bytes = self.signing.to_bytes();
        bytes.zeroize();
        // SigningKey itself is dropped here; the local copy above is
        // zeroized explicitly so the wipe is auditable in code.
        serde_json::json!({
            "device_pubkey": pubkey,
            "temp_key_wiped": true,
        })
    }
}

/// 8-char pairing code, unambiguous alphabet, grouped `XXXX-XXXX`
/// (same format as the PowerShell bootstrap).
pub fn pairing_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    let mut rng = OsRng;
    let chars: Vec<char> = (0..8)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect();
    format!(
        "{}-{}",
        chars[..4].iter().collect::<String>(),
        chars[4..].iter().collect::<String>()
    )
}

/// Plain-language consent banner. Shown before anything connects;
/// stays visible for the whole session in the real UI.
pub fn consent_banner(code: &str, desktop: &str, scopes: &[Scope], ttl_secs: u64) -> String {
    let scope_list: Vec<&str> = scopes.iter().map(|s| s.as_str()).collect();
    format!(
        "Mycelium temporary access\n\
         Pairing code: {code}\n\
         Desktop scope: {desktop}\n\
         Requested scopes: {}\n\
         Session length: up to {} minutes, then it expires on its own.\n\
         Who can connect: Avery's fleet, only after pairing approval.\n\
         How to kill it: close this window or press Ctrl-C at any time.\n\
         Nothing is installed and nothing persists unless enroll is\n\
         separately approved. Type YES to continue:",
        scope_list.join(", "),
        ttl_secs / 60
    )
}

/// Local consent is an exact typed `YES`. Anything else refuses.
pub fn consent_granted(input: &str) -> bool {
    input.trim() == "YES"
}

/// Read-only machine inventory. Metadata only, never file contents,
/// never secrets, never BitLocker recovery keys.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Inventory {
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub user: String,
    pub admin: bool,
    pub schema: String,
}

pub fn inventory() -> Inventory {
    let hostname = std::env::var("COMPUTERNAME")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "unknown".to_string())
        });
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "unknown".to_string());
    Inventory {
        hostname,
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        user,
        admin: is_admin(),
        schema: "tetanus/inventory@1".to_string(),
    }
}

#[cfg(unix)]
fn is_admin() -> bool {
    // /proc/self/status Uid line, effective uid field. No libc dep.
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                let fields: Vec<&str> = rest.split_whitespace().collect();
                if fields.len() >= 2 {
                    return fields[1] == "0";
                }
            }
        }
    }
    false
}

#[cfg(not(unix))]
fn is_admin() -> bool {
    // Windows elevation check lands with the Windows proof; report
    // false rather than guessing. The bootstrap inventory is the
    // authority on Windows until then.
    false
}

/// Unsigned cert body. Canonical bytes are the JSON serialization of
/// this struct; the custodian signs exactly those bytes fleet-side.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CertBody {
    pub device_pubkey: String,
    pub desktop: String,
    pub scopes: Vec<Scope>,
    pub issued_at: u64,
    pub expires_at: u64,
    pub session_id: String,
    pub serial: String,
}

impl CertBody {
    pub fn canonical_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("cert body serializes")
    }
}

/// Custodian-signed session cert. Tetanus only verifies; signing
/// happens fleet-side at pairing approval (fleet custodian signer).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cert {
    pub body: CertBody,
    /// Hex Ed25519 signature by the custodian key over canonical bytes.
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertError {
    BadCustodianKey,
    BadSignatureEncoding,
    SignatureMismatch,
    Expired,
    NotYetValid,
    TtlTooLong,
    DeviceKeyMismatch,
    ScopeNotGranted(Scope),
}

impl std::fmt::Display for CertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for CertError {}

impl Cert {
    /// Sign a cert body. Fleet-side in production; here so tests (and
    /// only tests, with a throwaway key) can mint certs. No real
    /// custodian secret ever lives in this binary.
    pub fn sign(body: CertBody, custodian: &SigningKey) -> Self {
        let signature = hex::encode(custodian.sign(&body.canonical_bytes()).to_bytes());
        Self { body, signature }
    }

    /// Verify signature, validity window, TTL cap, device binding,
    /// and required scope. Fail closed on every check.
    pub fn verify(
        &self,
        custodian_pubkey_hex: &str,
        device_pubkey_hex: &str,
        required: Scope,
        now: u64,
    ) -> Result<(), CertError> {
        let key_bytes = hex::decode(custodian_pubkey_hex)
            .map_err(|_| CertError::BadCustodianKey)?;
        let key_array: [u8; 32] = key_bytes
            .try_into()
            .map_err(|_| CertError::BadCustodianKey)?;
        let verifying = VerifyingKey::from_bytes(&key_array)
            .map_err(|_| CertError::BadCustodianKey)?;
        let sig_bytes =
            hex::decode(&self.signature).map_err(|_| CertError::BadSignatureEncoding)?;
        let sig_array: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| CertError::BadSignatureEncoding)?;
        verifying
            .verify(
                &self.body.canonical_bytes(),
                &Signature::from_bytes(&sig_array),
            )
            .map_err(|_| CertError::SignatureMismatch)?;
        if self.body.expires_at.saturating_sub(self.body.issued_at) > MAX_TTL_SECS {
            return Err(CertError::TtlTooLong);
        }
        if now < self.body.issued_at {
            return Err(CertError::NotYetValid);
        }
        if now >= self.body.expires_at {
            return Err(CertError::Expired);
        }
        if self.body.device_pubkey != device_pubkey_hex {
            return Err(CertError::DeviceKeyMismatch);
        }
        if !self.body.scopes.contains(&required) {
            return Err(CertError::ScopeNotGranted(required));
        }
        Ok(())
    }
}

/// Session lifetime: hard expiry plus idle timeout. Any kill path
/// (disconnect, revoke, expiry) ends the session; fail closed.
#[derive(Debug, Clone)]
pub struct Session {
    pub started_at: u64,
    pub ttl_secs: u64,
    pub idle_secs: u64,
    pub last_activity: u64,
    pub killed: bool,
}

impl Session {
    pub fn new(now: u64, ttl_secs: u64, idle_secs: u64) -> Self {
        Self {
            started_at: now,
            ttl_secs: ttl_secs.min(MAX_TTL_SECS),
            idle_secs,
            last_activity: now,
            killed: false,
        }
    }
    pub fn touch(&mut self, now: u64) {
        self.last_activity = now;
    }
    pub fn kill(&mut self) {
        self.killed = true;
    }
    pub fn is_live(&self, now: u64) -> bool {
        !self.killed
            && now < self.started_at + self.ttl_secs
            && now < self.last_activity + self.idle_secs
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Secret-free audit log, JSONL. Keys that look like secret material
/// are refused, so a careless caller cannot log a token or key.
#[derive(Debug, Default)]
pub struct AuditLog {
    pub entries: Vec<serde_json::Value>,
}

impl AuditLog {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn record(
        &mut self,
        event: &str,
        fields: serde_json::Value,
    ) -> Result<(), String> {
        if let Some(obj) = fields.as_object() {
            for key in obj.keys() {
                let k = key.to_ascii_lowercase();
                if k.contains("secret")
                    || k.contains("password")
                    || k.contains("token")
                    || k.contains("private")
                    || k.contains("auth_key")
                {
                    return Err(format!("refusing to audit secret-like field: {key}"));
                }
            }
        }
        self.entries.push(serde_json::json!({
            "ts": now_unix(),
            "event": event,
            "fields": fields,
        }));
        Ok(())
    }
    pub fn to_jsonl(&self) -> String {
        self.entries
            .iter()
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub fn append_to_file(&self, path: &std::path::Path) -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        writeln!(f, "{}", self.to_jsonl())
    }
}

/// Transport seam. The agent dials out; there is no listener.
/// Loopback is the test transport for this slice; iroh is the
/// production dial-out (skeleton behind the `iroh` feature).
pub trait Transport {
    fn send(&mut self, msg: &[u8]) -> Result<(), String>;
    fn recv(&mut self) -> Result<Option<Vec<u8>>, String>;
}

/// In-memory loopback: sent messages queue for recv. Used by tests
/// and by the shell-scope proof. Not a network transport.
#[derive(Debug, Default)]
pub struct LoopbackTransport {
    queue: VecDeque<Vec<u8>>,
}

impl LoopbackTransport {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Transport for LoopbackTransport {
    fn send(&mut self, msg: &[u8]) -> Result<(), String> {
        self.queue.push_back(msg.to_vec());
        Ok(())
    }
    fn recv(&mut self) -> Result<Option<Vec<u8>>, String> {
        Ok(self.queue.pop_front())
    }
}

/// iroh dial-out skeleton. Grounded in the fleet tree
/// (`mycelium-iroh-discovery`: endpoint keys identify transport
/// peers, never permission grants — the cert above is the permission
/// layer; `mycelium-cli pair --iroh` behind the `iroh-sync` feature
/// is the pairing seam to reuse). Wiring the real endpoint is the
/// next slice, proven on a real Windows box; until then this
/// returns NotImplemented rather than faking a session.
#[cfg(feature = "iroh")]
pub mod iroh_transport {
    pub const ALPN: &[u8] = b"mycelium/temp-access/1";

    pub struct IrohTransport {
        pub rendezvous_endpoint_id: String,
    }

    impl super::Transport for IrohTransport {
        fn send(&mut self, _msg: &[u8]) -> Result<(), String> {
            Err("iroh transport not wired yet: rendezvous dial-out is the next slice".into())
        }
        fn recv(&mut self) -> Result<Option<Vec<u8>>, String> {
            Err("iroh transport not wired yet: rendezvous dial-out is the next slice".into())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellError {
    ScopeNotGranted,
    SeparateApprovalMissing,
    SessionNotLive,
    SpawnFailed(String),
}

impl std::fmt::Display for ShellError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ShellError {}

/// Execute one shell command, loopback-proof slice only.
///
/// Gates, all required, fail closed:
/// * cert verified by caller and carrying `shell` scope,
/// * separate shell approval (`shell_approved`), never bundled with
///   pairing/inventory approval,
/// * session live (not expired/idle/killed).
///
/// Every command and its exit status are audit-logged. This is the
/// tetanus capability with a consent story; network shell does not
/// exist until the iroh transport is wired and receipted.
pub fn execute_shell_command(
    cert: &Cert,
    custodian_pubkey_hex: &str,
    device_pubkey_hex: &str,
    shell_approved: bool,
    session: &Session,
    now: u64,
    command: &str,
    audit: &mut AuditLog,
) -> Result<String, ShellError> {
    if !shell_approved {
        let _ = audit.record(
            "shell.denied",
            serde_json::json!({"reason": "separate-approval-missing"}),
        );
        return Err(ShellError::SeparateApprovalMissing);
    }
    cert.verify(custodian_pubkey_hex, device_pubkey_hex, Scope::Shell, now)
        .map_err(|_| ShellError::ScopeNotGranted)?;
    if !session.is_live(now) {
        return Err(ShellError::SessionNotLive);
    }
    let _ = audit.record(
        "shell.command",
        serde_json::json!({"command": command, "session_id": cert.body.session_id}),
    );
    let output = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", command])
            .output()
    } else {
        std::process::Command::new("sh")
            .args(["-c", command])
            .output()
    }
    .map_err(|e| ShellError::SpawnFailed(e.to_string()))?;
    let _ = audit.record(
        "shell.result",
        serde_json::json!({
            "command": command,
            "exit_code": output.status.code(),
            "stdout_bytes": output.stdout.len(),
            "stderr_bytes": output.stderr.len(),
        }),
    );
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Enrolled,
    Vanished,
    Expired,
    Revoked,
}

/// End the session enroll-or-vanish. Either way the temp device key
/// is wiped; enroll mints a fresh node key (returned as its public
/// half for the receipt — the private half belongs to the installed
/// node, never to this temp session).
pub fn end_session(
    ending: Ending,
    device: DeviceKey,
    audit: &mut AuditLog,
) -> serde_json::Value {
    let wipe = device.wipe();
    let (ending_str, fresh_node_pubkey) = match ending {
        Ending::Enrolled => {
            let node = DeviceKey::generate();
            let pubkey = node.public_hex();
            // In production the node private key is handed to the
            // installed Mycelium node, not retained here. This slice
            // only proves the fresh-key + wipe receipt shape.
            let _ = node.wipe();
            ("enrolled", Some(pubkey))
        }
        Ending::Vanished => ("vanished", None),
        Ending::Expired => ("expired", None),
        Ending::Revoked => ("revoked", None),
    };
    let receipt = serde_json::json!({
        "schema": "tetanus/session-receipt@1",
        "ending": ending_str,
        "fresh_node_pubkey": fresh_node_pubkey,
        "wipe": wipe,
    });
    let _ = audit.record("session.ended", receipt.clone());
    receipt
}

#[cfg(test)]
mod tests {
    use super::*;

    fn custodian() -> SigningKey {
        // Throwaway test key only. No real custodian secret in tree.
        let mut seed = [0u8; 32];
        OsRng.fill_bytes(&mut seed);
        SigningKey::from_bytes(&seed)
    }

    fn cert_for(
        custodian: &SigningKey,
        device: &DeviceKey,
        scopes: Vec<Scope>,
        issued: u64,
        expires: u64,
    ) -> Cert {
        Cert::sign(
            CertBody {
                device_pubkey: device.public_hex(),
                desktop: "personal".into(),
                scopes,
                issued_at: issued,
                expires_at: expires,
                session_id: "test-session".into(),
                serial: "test-serial-1".into(),
            },
            custodian,
        )
    }

    #[test]
    fn pairing_code_format() {
        let code = pairing_code();
        assert_eq!(code.len(), 9);
        assert_eq!(&code[4..5], "-");
        assert!(code.chars().all(|c| c == '-' || c.is_ascii_alphanumeric()));
        assert!(!code.contains('0') && !code.contains('O') && !code.contains('1'));
    }

    #[test]
    fn consent_refusal_and_acceptance() {
        assert!(consent_granted("YES"));
        assert!(consent_granted("  YES\n"));
        assert!(!consent_granted("yes"));
        assert!(!consent_granted(""));
        assert!(!consent_granted("YES please"));
    }

    #[test]
    fn cert_scope_and_expiry() {
        let cust = custodian();
        let cust_pub = hex::encode(cust.verifying_key().to_bytes());
        let device = DeviceKey::generate();
        let cert = cert_for(&cust, &device, Scope::defaults(), 1000, 1000 + 3600);
        assert!(cert
            .verify(&cust_pub, &device.public_hex(), Scope::Inventory, 2000)
            .is_ok());
        // Shell not in default scopes.
        assert_eq!(
            cert.verify(&cust_pub, &device.public_hex(), Scope::Shell, 2000),
            Err(CertError::ScopeNotGranted(Scope::Shell))
        );
        // Expired.
        assert_eq!(
            cert.verify(&cust_pub, &device.public_hex(), Scope::Inventory, 9999),
            Err(CertError::Expired)
        );
        // Wrong device key.
        let other = DeviceKey::generate();
        assert_eq!(
            cert.verify(&cust_pub, &other.public_hex(), Scope::Inventory, 2000),
            Err(CertError::DeviceKeyMismatch)
        );
        // Tampered body fails signature.
        let mut tampered = cert.clone();
        tampered.body.desktop = "fpl".into();
        assert_eq!(
            tampered.verify(&cust_pub, &device.public_hex(), Scope::Inventory, 2000),
            Err(CertError::SignatureMismatch)
        );
    }

    #[test]
    fn session_expiry_idle_and_kill() {
        let mut s = Session::new(1000, 3600, 900);
        assert!(s.is_live(1500));
        assert!(!s.is_live(1000 + 3601)); // hard expiry
        s.touch(4000);
        assert!(!s.is_live(4000 + 901)); // idle, also past ttl
        let mut s2 = Session::new(1000, 3600, 900);
        s2.kill();
        assert!(!s2.is_live(1100));
    }

    #[test]
    fn inventory_shape() {
        let inv = inventory();
        let v = serde_json::to_value(&inv).unwrap();
        for key in ["hostname", "os", "arch", "user", "admin", "schema"] {
            assert!(v.get(key).is_some(), "missing {key}");
        }
        assert_eq!(v["schema"], "tetanus/inventory@1");
    }

    #[test]
    fn audit_refuses_secret_like_fields() {
        let mut audit = AuditLog::new();
        assert!(audit
            .record("x", serde_json::json!({"pairing_code": "ABCD-EFGH"}))
            .is_ok());
        assert!(audit
            .record("x", serde_json::json!({"auth_key": "nope"}))
            .is_err());
        assert!(audit
            .record("x", serde_json::json!({"private_key": "nope"}))
            .is_err());
        assert!(!audit.to_jsonl().contains("nope"));
    }

    #[test]
    fn loopback_transport_roundtrip() {
        let mut t = LoopbackTransport::new();
        t.send(b"hello").unwrap();
        assert_eq!(t.recv().unwrap().unwrap(), b"hello");
        assert!(t.recv().unwrap().is_none());
    }

    #[test]
    fn shell_denied_without_scope_or_approval() {
        let cust = custodian();
        let cust_pub = hex::encode(cust.verifying_key().to_bytes());
        let device = DeviceKey::generate();
        let mut audit = AuditLog::new();
        let mut session = Session::new(1000, 3600, 900);
        session.touch(1900);

        // No shell scope in cert, even with approval flag.
        let cert = cert_for(&cust, &device, Scope::defaults(), 1000, 4600);
        assert_eq!(
            execute_shell_command(
                &cert,
                &cust_pub,
                &device.public_hex(),
                true,
                &session,
                2000,
                "echo hi",
                &mut audit
            ),
            Err(ShellError::ScopeNotGranted)
        );

        // Shell scope present but separate approval missing.
        let cert = cert_for(
            &cust,
            &device,
            vec![Scope::Inventory, Scope::Shell],
            1000,
            4600,
        );
        assert_eq!(
            execute_shell_command(
                &cert,
                &cust_pub,
                &device.public_hex(),
                false,
                &session,
                2000,
                "echo hi",
                &mut audit
            ),
            Err(ShellError::SeparateApprovalMissing)
        );

        // Both gates pass over loopback proof: command runs, audited.
        let out = execute_shell_command(
            &cert,
            &cust_pub,
            &device.public_hex(),
            true,
            &session,
            2000,
            "echo tetanus-proof",
            &mut audit,
        )
        .unwrap();
        assert!(out.contains("tetanus-proof"));
        assert!(audit.to_jsonl().contains("shell.command"));
    }

    #[test]
    fn enroll_mints_fresh_key_and_wipes_temp() {
        let device = DeviceKey::generate();
        let temp_pub = device.public_hex();
        let mut audit = AuditLog::new();
        let receipt = end_session(Ending::Enrolled, device, &mut audit);
        assert_eq!(receipt["ending"], "enrolled");
        assert_eq!(receipt["wipe"]["temp_key_wiped"], true);
        let fresh = receipt["fresh_node_pubkey"].as_str().unwrap();
        assert_ne!(fresh, temp_pub);
    }

    #[test]
    fn vanish_receipt() {
        let device = DeviceKey::generate();
        let mut audit = AuditLog::new();
        let receipt = end_session(Ending::Vanished, device, &mut audit);
        assert_eq!(receipt["ending"], "vanished");
        assert!(receipt["fresh_node_pubkey"].is_null());
        assert_eq!(receipt["wipe"]["temp_key_wiped"], true);
    }
}
