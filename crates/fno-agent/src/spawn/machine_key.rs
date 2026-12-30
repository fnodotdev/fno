//! This machine's Ed25519 signing key, and the peer keys it has pinned.
//!
//! Every cross-host mail row is signed with the sending machine's key on
//! insert and checked on pull. Trust is first use: the first key a receiver
//! sees for a host is pinned in its own agents home, and a later different
//! key for that host is refused until the user re-pins it. A key changes
//! only when the user rotates it (`fno-agent mail-remote key rotate`).
//!
//! A pin the user stands behind is also listed in a second file, the
//! confirmed pins: the user's `key pin` writes it, and the first use of a key
//! by mail does not. The question bus reads only confirmed keys. Every
//! read-change-write of either file holds one lock.
//!
//! The same module mints the per-machine store token: an EdDSA JWT signed by
//! one key the user holds, which sqld checks with `--auth-jwt-key-file`.
//! sqld ignores `sub` and grants full access to a token with no access
//! claim, so the token does not limit what a machine may write.
//!
//! The same user key signs a user certificate: one user name bound to one
//! machine key. A machine that holds its own certificate signs the wide law
//! it records, and binds peer wide law only when that user key proves it.

use crate::backlog::api::ApiError;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

pub fn key_path(root: &Path) -> PathBuf {
    root.join("machine_key.pk8")
}

pub fn pins_path(root: &Path) -> PathBuf {
    root.join("machine_pins.json")
}

pub fn cert_path(root: &Path) -> PathBuf {
    root.join("user_cert.txt")
}

pub struct MachineKey {
    pair: Ed25519KeyPair,
}

impl MachineKey {
    /// Read the key at `path`, or create it when the file is absent. Two
    /// processes racing the first read both end with the one key that won
    /// the `create_new`.
    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        match std::fs::read(path) {
            Ok(bytes) => Self::from_pkcs8(path, &bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let bytes = generate()?;
                match write_private(path, &bytes, false) {
                    Ok(()) => Self::from_pkcs8(path, &bytes),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        Self::from_pkcs8(path, &std::fs::read(path).map_err(|e| e.to_string())?)
                    }
                    Err(e) => Err(format!("{}: {e}", path.display())),
                }
            }
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Replace the key at `path` with a new one. Peers that pinned the old
    /// key refuse rows signed by this one until the user re-pins there.
    pub fn rotate(path: &Path) -> Result<Self, String> {
        let bytes = generate()?;
        write_private(path, &bytes, true).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::from_pkcs8(path, &bytes)
    }

    fn from_pkcs8(path: &Path, bytes: &[u8]) -> Result<Self, String> {
        Ed25519KeyPair::from_pkcs8(bytes)
            .map(|pair| Self { pair })
            .map_err(|e| format!("{}: not an Ed25519 PKCS#8 key: {e}", path.display()))
    }

    /// The public key, base64url without padding.
    pub fn public_key(&self) -> String {
        B64.encode(self.pair.public_key().as_ref())
    }

    /// The signature over `bytes`, base64url without padding.
    pub fn sign(&self, bytes: &[u8]) -> String {
        B64.encode(self.pair.sign(bytes).as_ref())
    }
}

/// This machine's own key, from the agents home.
#[cfg(not(test))]
pub fn own() -> Result<MachineKey, String> {
    let home = crate::paths::AgentsHome::from_env();
    home.ensure_root().map_err(|e| e.to_string())?;
    MachineKey::load_or_create(&key_path(home.root()))
}

/// Tests sign with one key per process, never the real home's.
#[cfg(test)]
pub fn own() -> Result<MachineKey, String> {
    static TEST_KEY: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let bytes = TEST_KEY.get_or_init(|| generate().unwrap());
    MachineKey::from_pkcs8(Path::new("test key"), bytes)
}

fn generate() -> Result<Vec<u8>, String> {
    Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map(|doc| doc.as_ref().to_vec())
        .map_err(|_| "could not generate an Ed25519 key".to_string())
}

/// Write `bytes` owner-only. `replace` writes a sibling and renames it over
/// the target, so a reader never sees half a key.
fn write_private(path: &Path, bytes: &[u8], replace: bool) -> std::io::Result<()> {
    let target = if replace {
        let mut sibling = path.as_os_str().to_owned();
        sibling.push(".new");
        PathBuf::from(sibling)
    } else {
        path.to_path_buf()
    };
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    if replace {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&target)?.write_all(bytes)?;
    if replace {
        std::fs::rename(&target, path)?;
    }
    Ok(())
}

pub fn verify(public_key: &str, bytes: &[u8], signature: &str) -> bool {
    match (B64.decode(public_key), B64.decode(signature)) {
        (Ok(key), Ok(sig)) => UnparsedPublicKey::new(&ED25519, key)
            .verify(bytes, &sig)
            .is_ok(),
        _ => false,
    }
}

/// A short stable name for a key: 16 hex of its SHA-256.
pub fn fingerprint(public_key: &str) -> String {
    let digest = Sha256::digest(public_key.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// How a pulled row's sender was trusted.
#[derive(Debug, PartialEq, Eq)]
pub enum Trust {
    /// Signed by the key already pinned for its host.
    Pinned,
    /// Signed, and the first key seen for its host: now pinned.
    FirstUse,
    /// Unsigned, from a host with no pin: a sender not yet upgraded. A
    /// pinned host always signs, so its unsigned rows never land here.
    Unsigned,
}

/// Why a row was not trusted. `Untrusted` is the row's fault and final:
/// a bad signature, a key that disagrees with the pin, an unsigned row from
/// a pinned host. `Store` is this machine's pin file failing to read or
/// write; the row itself may be genuine, so it waits for a later beat.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Untrusted(String),
    Store(String),
}

type Pins = BTreeMap<String, String>;

fn load_pins(path: &Path) -> Result<Pins, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Pins::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn save_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let tmp = path.with_extension("json.new");
    let body = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, body)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The confirmed pins beside `pins_file`. A build that predates it never
/// reads or writes it.
pub fn confirmed_path(pins_file: &Path) -> PathBuf {
    pins_file.with_file_name("machine_pins_confirmed.json")
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Confirmed {
    /// Host to the key the user stands behind.
    #[serde(default)]
    confirmed: BTreeMap<String, String>,
    /// Hosts the user removed; their rows stop counting as waiting.
    #[serde(default)]
    forgotten: BTreeSet<String>,
    /// Hosts confirmed by the first read that the user has not heard of yet.
    #[serde(default)]
    unannounced: BTreeSet<String>,
}

/// Hold the one lock of both pin files. It releases when the file closes.
fn lock(pins_file: &Path) -> Result<std::fs::File, ApiError> {
    let path = pins_file.with_file_name("machine_pins.lock");
    let failed = |e: std::io::Error| ApiError(format!("{}: {e}", path.display()));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(failed)?;
    // SAFETY: flock is an advisory-lock syscall on the descriptor this
    // function just opened; it touches no memory.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } < 0 {
        return Err(failed(std::io::Error::last_os_error()));
    }
    Ok(file)
}

fn load_confirmed(pins_file: &Path) -> Result<Option<Confirmed>, ApiError> {
    let path = confirmed_path(pins_file);
    let failed = |e: String| ApiError(format!("{}: {e}", path.display()));
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| failed(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failed(e.to_string())),
    }
}

/// The confirmed pins, made on the first read from every pin that stands
/// then. Call it with the lock held. The file existing means that is done, so
/// a file that does not parse is a fault and is never made again.
fn confirmed_locked(pins_file: &Path) -> Result<Confirmed, ApiError> {
    if let Some(found) = load_confirmed(pins_file)? {
        return Ok(found);
    }
    let pins = load_pins(pins_file).map_err(ApiError)?;
    let made = Confirmed {
        unannounced: pins.keys().cloned().collect(),
        confirmed: pins,
        forgotten: BTreeSet::new(),
    };
    save_json(&confirmed_path(pins_file), &made).map_err(ApiError)?;
    Ok(made)
}

/// Both pin files as one read, for a reader that admits confirmed keys only.
pub(crate) struct Trusted {
    pins: Pins,
    confirmed: Confirmed,
}

impl Trusted {
    pub(crate) fn pin_of(&self, host: &str) -> Option<&str> {
        self.pins.get(host).map(String::as_str)
    }

    /// Whether `host`'s current pin is one the user stands behind.
    pub(crate) fn confirmed_host(&self, host: &str) -> bool {
        self.pin_of(host).is_some() && self.confirmed.confirmed.get(host) == self.pins.get(host)
    }

    /// Whether `key` is the confirmed pin of any host. A renamed machine
    /// keeps its key.
    pub(crate) fn confirmed_key(&self, key: &str) -> bool {
        self.confirmed
            .confirmed
            .iter()
            .any(|(host, held)| held == key && self.pin_of(host) == Some(key))
    }

    pub(crate) fn forgotten(&self, host: &str) -> bool {
        self.confirmed.forgotten.contains(host)
    }

    pub(crate) fn unannounced(&self) -> Vec<String> {
        self.confirmed.unannounced.iter().cloned().collect()
    }
}

/// Read both pin files, making the confirmed pins on the first call. Reading
/// never pins.
pub(crate) fn trusted(pins_file: &Path) -> Result<Trusted, ApiError> {
    let confirmed = match load_confirmed(pins_file)? {
        Some(found) => found,
        None => {
            let _lock = lock(pins_file)?;
            confirmed_locked(pins_file)?
        }
    };
    let pins = load_pins(pins_file).map_err(ApiError)?;
    Ok(Trusted { pins, confirmed })
}

/// The user heard which hosts the first read confirmed.
pub(crate) fn announced(pins_file: &Path) -> Result<(), ApiError> {
    let _lock = lock(pins_file)?;
    let mut confirmed = confirmed_locked(pins_file)?;
    confirmed.unannounced.clear();
    save_json(&confirmed_path(pins_file), &confirmed).map_err(ApiError)
}

/// Pin `public_key` for `host` and confirm it, replacing any earlier pin: the
/// user's own act.
pub fn pin(pins_file: &Path, host: &str, public_key: &str) -> Result<(), String> {
    if B64.decode(public_key).map(|k| k.len()) != Ok(32) {
        return Err(format!(
            "{public_key:?} is not a base64url Ed25519 public key"
        ));
    }
    let _lock = lock(pins_file).map_err(|e| e.0)?;
    let mut confirmed = confirmed_locked(pins_file).map_err(|e| e.0)?;
    let mut pins = load_pins(pins_file)?;
    pins.insert(host.to_string(), public_key.to_string());
    save_json(pins_file, &pins)?;
    confirmed
        .confirmed
        .insert(host.to_string(), public_key.to_string());
    confirmed.forgotten.remove(host);
    save_json(&confirmed_path(pins_file), &confirmed)
}

/// Remove both pins of `host` and remember it, so its rows stop counting as
/// waiting. A later `pin` clears that.
pub(crate) fn forget(pins_file: &Path, host: &str) -> Result<(), ApiError> {
    let _lock = lock(pins_file)?;
    let mut confirmed = confirmed_locked(pins_file)?;
    let mut pins = load_pins(pins_file).map_err(ApiError)?;
    pins.remove(host);
    save_json(pins_file, &pins).map_err(ApiError)?;
    confirmed.confirmed.remove(host);
    confirmed.unannounced.remove(host);
    confirmed.forgotten.insert(host.to_string());
    save_json(&confirmed_path(pins_file), &confirmed).map_err(ApiError)
}

fn other_key(host: &str, pinned: &str, public_key: &str) -> Refusal {
    Refusal::Untrusted(format!(
        "{host} is pinned to key {} but this row carries key {}. If {host} rotated its \
         key, re-pin it here: fno-agent mail-remote key pin {host} {public_key}",
        fingerprint(pinned),
        fingerprint(public_key)
    ))
}

/// Pin the first key seen for `host`, unconfirmed. The confirmed pins are
/// made before it, so a first use is never among them.
fn first_use(pins_file: &Path, host: &str, public_key: &str) -> Result<Trust, Refusal> {
    let store = |e: ApiError| Refusal::Store(e.0);
    let _lock = lock(pins_file).map_err(store)?;
    if let Err(e) = confirmed_locked(pins_file) {
        if !confirmed_path(pins_file).exists() {
            return Err(store(e));
        }
    }
    let mut pins = load_pins(pins_file).map_err(Refusal::Store)?;
    match pins.get(host) {
        Some(key) if key == public_key => Ok(Trust::Pinned),
        Some(key) => Err(other_key(host, key, public_key)),
        None => {
            pins.insert(host.to_string(), public_key.to_string());
            save_json(pins_file, &pins).map_err(Refusal::Store)?;
            Ok(Trust::FirstUse)
        }
    }
}

/// Decide whether a row from `host` is trusted. `signed` is the row's
/// public key and signature over `bytes`. An unknown key is pinned.
pub fn check(
    pins_file: &Path,
    host: &str,
    signed: Option<(&str, &str)>,
    bytes: &[u8],
) -> Result<Trust, Refusal> {
    let pins = load_pins(pins_file).map_err(Refusal::Store)?;
    let pinned = pins.get(host);
    let Some((public_key, signature)) = signed else {
        return match pinned {
            Some(key) => Err(Refusal::Untrusted(format!(
                "unsigned row from {host}, which is pinned to key {}",
                fingerprint(key)
            ))),
            None => Ok(Trust::Unsigned),
        };
    };
    if !verify(public_key, bytes, signature) {
        return Err(Refusal::Untrusted(format!(
            "the signature from {host} (key {}) does not verify",
            fingerprint(public_key)
        )));
    }
    match pinned {
        Some(key) if key == public_key => Ok(Trust::Pinned),
        Some(key) => Err(other_key(host, key, public_key)),
        None => first_use(pins_file, host, public_key),
    }
}

/// The public key in the SubjectPublicKeyInfo PEM sqld's
/// `--auth-jwt-key-file` reads.
fn public_pem(public_key: &[u8]) -> String {
    // The fixed DER prefix of an Ed25519 SubjectPublicKeyInfo (RFC 8410).
    let mut der = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    der.extend_from_slice(public_key);
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    format!("-----BEGIN PUBLIC KEY-----\n{body}\n-----END PUBLIC KEY-----\n")
}

/// An EdDSA JWT for `machine`, signed by `key`: one sqld access token per
/// machine, all from the one key the user holds. `sub` names the machine
/// for the reader only; sqld does not scope the token by it.
pub fn mint_token(key: &MachineKey, machine: &str, issued_at: u64) -> String {
    let header = B64.encode(br#"{"alg":"EdDSA","typ":"JWT"}"#);
    let claims = B64.encode(serde_json::json!({"sub": machine, "iat": issued_at}).to_string());
    let signing_input = format!("{header}.{claims}");
    let signature = key.sign(signing_input.as_bytes());
    format!("{signing_input}.{signature}")
}

/// The tag a certificate signature covers, so a certificate never reads as
/// a store token the same user key signed.
const CERT_TAG: &[u8] = b"fno-user-cert-v1\n";

/// What a user certificate binds: a user name and user key to one machine key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserCert {
    pub user: String,
    pub user_key: String,
    pub machine_key: String,
}

/// A certificate line, `<payload>.<signature>`, both base64url: the user
/// key's signature over the user name and `machine_key`.
pub fn mint_cert(user_key: &MachineKey, user: &str, machine_key: &str, issued_at: u64) -> String {
    let payload = serde_json::json!({
        "v": 1,
        "user": user,
        "user_key": user_key.public_key(),
        "machine_key": machine_key,
        "iat": issued_at,
    })
    .to_string();
    let signed = [CERT_TAG, payload.as_bytes()].concat();
    format!("{}.{}", B64.encode(&payload), user_key.sign(&signed))
}

/// The certificate a line carries, when the user key it names signed it.
/// The user key is self-asserted: a reader decides whether to trust it.
pub fn read_cert(line: &str) -> Option<UserCert> {
    let (payload, signature) = line.trim().split_once('.')?;
    let bytes = B64.decode(payload).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if value.get("v") != Some(&serde_json::json!(1)) {
        return None;
    }
    let field = |key: &str| value.get(key)?.as_str().map(str::to_string);
    let cert = UserCert {
        user: field("user").filter(|u| crate::identity::is_sender_token(u))?,
        user_key: field("user_key")?,
        machine_key: field("machine_key")?,
    };
    verify(&cert.user_key, &[CERT_TAG, &bytes].concat(), signature).then_some(cert)
}

/// The certificate installed under `root`, with its line, when its user key
/// signed it. It may name an older machine key: `rotate` leaves it in place.
pub fn installed_cert(root: &Path) -> Option<(String, UserCert)> {
    let line = std::fs::read_to_string(cert_path(root)).ok()?;
    let line = line.trim().to_string();
    read_cert(&line).map(|cert| (line, cert))
}

/// Install `line` at `path` when it verifies and names `own_key`. A refusal
/// writes nothing.
fn install_cert(path: &Path, line: &str, own_key: &str) -> Result<String, String> {
    let cert = read_cert(line).ok_or_else(|| {
        "the certificate does not verify: the user key it names did not sign it".to_string()
    })?;
    if cert.machine_key != own_key {
        return Err(format!(
            "the certificate is for machine key {}, but this machine's key is {}. Mint one \
             for this machine where the user key lives: fno-agent mail-remote key certify \
             <user-key-file> {} {own_key}",
            fingerprint(&cert.machine_key),
            fingerprint(own_key),
            cert.user
        ));
    }
    write_private(path, format!("{}\n", line.trim()).as_bytes(), true)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(format!(
        "installed: this machine is {} (user key {})\n",
        cert.user,
        fingerprint(&cert.user_key)
    ))
}

/// The `show` line for the installed certificate.
fn cert_line(root: &Path, own_key: &str) -> String {
    match installed_cert(root) {
        Some((_, cert)) if cert.machine_key == own_key => format!(
            "user: {} (user key {})\n",
            cert.user,
            fingerprint(&cert.user_key)
        ),
        Some((_, cert)) => format!(
            "user: {} (user key {}), but the certificate names machine key {}; it signs \
             nothing until a new one is installed\n",
            cert.user,
            fingerprint(&cert.user_key),
            fingerprint(&cert.machine_key)
        ),
        None if cert_path(root).exists() => format!(
            "no user certificate: {} does not verify\n",
            cert_path(root).display()
        ),
        None => "no user certificate\n".to_string(),
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

const USAGE: &str = "usage: fno-agent mail-remote key <show|rotate|pin <host> <public-key>|forget <host>|token <user-key-file> <machine>|certify <user-key-file> <user> <machine-public-key>|cert <certificate>>";

/// `fno-agent mail-remote key ...`: read, rotate and pin machine keys, mint
/// a machine's store token, and mint and install user certificates.
pub fn run(args: &[String]) -> i32 {
    let home = crate::paths::AgentsHome::from_env();
    let root = home.root().to_path_buf();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match words.as_slice() {
        ["show"] => own().map(|key| {
            let pins = load_pins(&pins_path(&root)).unwrap_or_default();
            let mut out = format!(
                "this machine: {} (key {})\n",
                key.public_key(),
                fingerprint(&key.public_key())
            );
            out.push_str(&cert_line(&root, &key.public_key()));
            let trusted = trusted(&pins_path(&root)).ok();
            for (host, key) in &pins {
                let mark = match &trusted {
                    Some(t) if t.confirmed_host(host) => "",
                    _ => ", not confirmed",
                };
                out.push_str(&format!(
                    "pinned {host}: {key} (key {}{mark})\n",
                    fingerprint(key)
                ));
            }
            out
        }),
        ["rotate"] => home
            .ensure_root()
            .map_err(|e| e.to_string())
            .and_then(|()| MachineKey::rotate(&key_path(&root)))
            .map(|key| {
                let mut out = format!(
                    "new key {} (key {}). Each peer refuses it until the user runs there: \
                     fno-agent mail-remote key pin {} {}\n",
                    key.public_key(),
                    fingerprint(&key.public_key()),
                    fno_mail::address::normalize_host(&crate::claims::hostname()),
                    key.public_key()
                );
                if let Some((_, cert)) = installed_cert(&root) {
                    out.push_str(&format!(
                        "The user certificate names the old key, so a wide decision refuses here \
                         until a new one is installed: fno-agent mail-remote key certify \
                         <user-key-file> {} {}\n",
                        cert.user,
                        key.public_key()
                    ));
                }
                out
            }),
        ["pin", host, public_key] => {
            let host = fno_mail::address::normalize_host(host);
            pin(&pins_path(&root), &host, public_key)
                .map(|()| format!("pinned {host} to key {}\n", fingerprint(public_key)))
        }
        ["forget", host] => {
            let host = fno_mail::address::normalize_host(host);
            home.ensure_root()
                .map_err(|e| e.to_string())
                .and_then(|()| forget(&pins_path(&root), &host).map_err(|e| e.0))
                .map(|()| format!("forgot {host}\n"))
        }
        ["token", user_key, machine] => {
            let path = Path::new(user_key);
            let created = !path.exists();
            MachineKey::load_or_create(path).and_then(|key| {
                let pem_path = path.with_extension("pub.pem");
                let raw = B64.decode(key.public_key()).map_err(|e| e.to_string())?;
                std::fs::write(&pem_path, public_pem(&raw))
                    .map_err(|e| format!("{}: {e}", pem_path.display()))?;
                let now = now_secs();
                eprintln!(
                    "{} the user key {}; sqld checks tokens with --auth-jwt-key-file {}. \
                     Set the token below as store.remote_token on {machine} only.",
                    if created { "created" } else { "read" },
                    path.display(),
                    pem_path.display()
                );
                Ok(format!("{}\n", mint_token(&key, machine, now)))
            })
        }
        ["certify", user_key, user, machine_key] => {
            if !crate::identity::is_sender_token(user) {
                Err(format!(
                    "{user:?} is not a plain user name (letters, digits, '-', '_', '.')"
                ))
            } else if B64.decode(machine_key).map(|k| k.len()) != Ok(32) {
                Err(format!(
                    "{machine_key:?} is not a base64url Ed25519 public key; \
                     `fno-agent mail-remote key show` prints it on that machine"
                ))
            } else {
                let path = Path::new(user_key);
                let created = !path.exists();
                MachineKey::load_or_create(path).map(|key| {
                    eprintln!(
                        "{} the user key {} (user key {}). Keep it off the fleet. On the \
                         machine with key {}, run: fno-agent mail-remote key cert <line>",
                        if created { "created" } else { "read" },
                        path.display(),
                        fingerprint(&key.public_key()),
                        fingerprint(machine_key)
                    );
                    format!("{}\n", mint_cert(&key, user, machine_key, now_secs()))
                })
            }
        }
        ["cert", line] => home
            .ensure_root()
            .map_err(|e| e.to_string())
            .and_then(|()| own())
            .and_then(|key| install_cert(&cert_path(&root), line, &key.public_key())),
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    match result {
        Ok(out) => {
            print!("{out}");
            0
        }
        Err(e) => {
            eprintln!("mail-remote key: {e}");
            1
        }
    }
}

#[cfg(test)]
#[path = "machine_key_tests.rs"]
mod tests;
