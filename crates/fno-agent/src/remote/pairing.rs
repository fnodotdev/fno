//! Pairing: the daemon's static key, the device store, one-time offers and
//! revoke.
//!
//! Both files live under `<agents home>/remote/` (0700) at mode 0600, and a
//! load refuses a file at any other mode, the way the daemon refuses a
//! loose socket directory.
//!
//! An offer is a URL the Mac prints as a QR:
//! `fno-remote://<tailnet-dns>:<port>#<base64url(daemon_pub || secret || expiry)>`,
//! with a 32-byte key, a 32-byte secret and an 8-byte big-endian unix expiry.
//! The device opens Noise IK to the door with the secret in its first
//! message. The store keeps only the secret's SHA-256, marks it used on
//! first success, and never accepts it again. A gateway offer carries the
//! gateway's path after the port, so a client that knows only the door
//! refuses it instead of opening the wrong wire.

use std::io::{Read, Write};
use std::path::Path;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::audit::{self, Entry};
use super::channel::{key32, Keypair, Rejection, KEY_LEN};
use super::grant::{Capability, Grant, Scope};
use crate::paths::{self, AgentsHome};

/// URL scheme of a pairing offer.
pub const OFFER_SCHEME: &str = "fno-remote://";
const SECRET_LEN: usize = 32;
/// Used and expired offers are kept this long so a late device reads
/// "used" or "expired" instead of "unknown", then pruned.
const OFFER_KEEP_SECS: u64 = 24 * 60 * 60;
/// A device's `last_seen_at` moves at most this often, so a polling phone
/// does not rewrite the store on every request.
const SEEN_STAMP_SECS: u64 = 60;

#[derive(Debug, thiserror::Error)]
pub enum PairError {
    #[error("io on {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("{0} is not mode 0600; refusing to read a key or device file others can open")]
    LooseFile(String),
    #[error("{path} is unreadable: {detail}")]
    Corrupt { path: String, detail: String },
    #[error("noise: {0}")]
    Channel(#[from] super::channel::ChannelError),
    #[error("os random source: {0}")]
    Random(String),
    #[error("bad offer: {0}")]
    BadOffer(String),
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> PairError + '_ {
    move |source| PairError::Io {
        path: path.display().to_string(),
        source,
    }
}

/// Seconds since the unix epoch.
pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Create the remote dir at 0700 under a 0700 agents root.
fn ensure_dir(home: &AgentsHome) -> Result<(), PairError> {
    home.ensure_root().map_err(io_err(home.root()))?;
    let dir = home.remote_dir();
    std::fs::create_dir_all(&dir).map_err(io_err(&dir))?;
    paths::set_dir_mode_0700(&dir).map_err(io_err(&dir))
}

/// Read a 0600 file; `None` when it does not exist.
pub(super) fn read_private(path: &Path) -> Result<Option<Vec<u8>>, PairError> {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_err(path)(e)),
    };
    // fstat the open handle, so a swap between check and read cannot pass.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file.metadata().map_err(io_err(path))?.permissions().mode();
        if mode & 0o777 != 0o600 {
            return Err(PairError::LooseFile(path.display().to_string()));
        }
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(io_err(path))?;
    Ok(Some(bytes))
}

/// Write a file at 0600 through a temp file and rename.
pub(super) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), PairError> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(io_err(dir))?;
    paths::set_file_mode_0600(tmp.path()).map_err(io_err(path))?;
    tmp.write_all(bytes).map_err(io_err(path))?;
    tmp.as_file().sync_all().map_err(io_err(path))?;
    tmp.persist(path).map_err(|e| io_err(path)(e.error))?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct KeyFile {
    private: String,
    public: String,
}

/// Take the remote dir's exclusive lock. The door and the pair/revoke
/// commands are separate processes; the lock keeps a pairing and a revoke
/// from losing each other's write, and keeps a first-run door and pair
/// from minting two different daemon keys.
pub(super) fn lock_remote(home: &AgentsHome) -> Result<std::fs::File, PairError> {
    ensure_dir(home)?;
    let lock_path = home.remote_devices_json().with_extension("json.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(io_err(&lock_path))?;
    paths::set_file_mode_0600(&lock_path).map_err(io_err(&lock_path))?;
    lock.lock().map_err(io_err(&lock_path))?;
    Ok(lock)
}

/// The daemon's static key, made on first use.
pub fn load_or_create_daemon_key(home: &AgentsHome) -> Result<Keypair, PairError> {
    let _lock = lock_remote(home)?;
    let path = home.remote_daemon_key();
    if let Some(bytes) = read_private(&path)? {
        let corrupt = |detail: String| PairError::Corrupt {
            path: path.display().to_string(),
            detail,
        };
        let file: KeyFile = serde_json::from_slice(&bytes).map_err(|e| corrupt(e.to_string()))?;
        let decode = |s: &str| STANDARD.decode(s).ok().as_deref().and_then(key32);
        return match (decode(&file.private), decode(&file.public)) {
            (Some(private), Some(public)) => Ok(Keypair { private, public }),
            _ => Err(corrupt("a key is not 32 base64 bytes".into())),
        };
    }
    let kp = super::channel::generate_keypair()?;
    let file = KeyFile {
        private: STANDARD.encode(kp.private),
        public: STANDARD.encode(kp.public),
    };
    let body = serde_json::to_vec_pretty(&file).expect("key file serializes");
    write_private(&path, &body)?;
    Ok(kp)
}

/// The listener a device paired through.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    /// A store row with no transport was written by the door.
    #[default]
    Door,
    Gateway,
}

/// The scope of a store row written before scopes existed.
fn whole_machine() -> Vec<Scope> {
    vec![Scope::All]
}

/// One paired device. The defaults are what a door-paired row reads as: no
/// capability, so an upgrade alone never widens what a phone can see.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// Base64 of the device's X25519 static public key.
    pub public_key: String,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    #[serde(default = "whole_machine")]
    pub scopes: Vec<Scope>,
    #[serde(default)]
    pub transport: Transport,
    #[serde(default)]
    pub confirmed: bool,
    pub paired_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<u64>,
}

impl Device {
    /// Filter stored grants for display or admission without changing contact timestamps.
    pub fn live(mut self) -> Self {
        if !self.confirmed {
            self.capabilities.retain(|cap| *cap == Capability::Observe);
        }
        self
    }

    /// Take the grant of the offer this device just redeemed. A door offer
    /// carries none and leaves the device as it was.
    fn take_grant(&mut self, grant: Option<Grant>) {
        if let Some(grant) = grant {
            self.capabilities = grant.capabilities;
            self.scopes = grant.scopes;
            self.transport = Transport::Gateway;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub device: Device,
    pub code: Option<String>,
    pub attempts: u8,
}

/// One pairing offer. Only the secret's hash is stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub secret_sha256: String,
    #[serde(default)]
    pub pending: Option<Pending>,
    #[serde(default)]
    pub approved: Option<(String, u8)>,
    pub expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_at: Option<u64>,
    /// What the pairing device inherits. None on a door offer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<Grant>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceStore {
    #[serde(default)]
    pub devices: Vec<Device>,
    #[serde(default)]
    pub offers: Vec<Offer>,
}

/// A device's id: 12 hex chars of BLAKE3 over its public key. Stable for a
/// key, so logs name the same device across sessions.
pub fn device_id(public: &[u8; KEY_LEN]) -> String {
    blake3::hash(public).to_hex().as_str()[..12].to_string()
}

fn secret_hash(secret: &[u8]) -> String {
    Sha256::digest(secret)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Why the door turned a device away. The door logs it; msg2 carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Revoked { device: String },
    UnknownDevice { device: String },
    OfferUnknown { device: String },
    WrongListener { device: String },
    OfferUsed { device: String },
    OfferExpired { device: String },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Revoked { device } => write!(f, "device {device}: revoked"),
            Refusal::UnknownDevice { device } => {
                write!(
                    f,
                    "device {device}: not paired and no pairing secret offered"
                )
            }
            Refusal::WrongListener { device } => {
                write!(f, "device {device}: gateway offers require the gateway")
            }
            Refusal::OfferUnknown { device } => {
                write!(f, "device {device}: pairing secret matches no offer")
            }
            Refusal::OfferUsed { device } => {
                write!(f, "device {device}: pairing offer already used")
            }
            Refusal::OfferExpired { device } => write!(f, "device {device}: pairing offer expired"),
        }
    }
}

/// What a new device sends in msg1.
#[derive(Debug, Serialize, Deserialize)]
pub struct PairClaim {
    /// Base64url (no padding) of the offer's secret.
    pub pair: String,
    #[serde(default)]
    pub name: Option<String>,
}

/// Spend the live offer `claim` names and return the grant it carries.
fn redeem(
    offers: &mut [Offer],
    claim: &[u8],
    now: u64,
    device: &str,
) -> Result<Option<Grant>, Refusal> {
    let device = || device.to_string();
    let unknown = || Refusal::UnknownDevice { device: device() };
    let claim: PairClaim = serde_json::from_slice(claim).map_err(|_| unknown())?;
    let secret = URL_SAFE_NO_PAD
        .decode(claim.pair.as_bytes())
        .map_err(|_| unknown())?;
    let hash = secret_hash(&secret);
    let Some(offer) = offers.iter_mut().find(|o| o.secret_sha256 == hash) else {
        return Err(Refusal::OfferUnknown { device: device() });
    };
    if offer.used_at.is_some() {
        return Err(Refusal::OfferUsed { device: device() });
    }
    if offer.expires_at <= now {
        return Err(Refusal::OfferExpired { device: device() });
    }
    offer.used_at = Some(now);
    Ok(offer.grant.clone())
}

/// The most characters of a device's own name the store keeps.
const NAME_CHARS: usize = 64;

/// The name a claim gives its device, safe to print: the device chose it,
/// and `devices` writes it to a terminal.
fn claimed_name(claim: &[u8]) -> Option<String> {
    let name = serde_json::from_slice::<PairClaim>(claim).ok()?.name?;
    let name: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_CHARS)
        .collect();
    (!name.trim().is_empty()).then_some(name)
}

/// Decide one handshake against the store. A paired key passes whatever it
/// claims; a live gateway offer in the claim also replaces its grant, which
/// is how a door-paired phone gains the gateway. An unknown key passes only
/// with a live offer's secret. Either way this call consumes the offer. A
/// revoked key never passes, even with a fresh offer: that device must make
/// a new key.
fn authorize(
    store: &mut DeviceStore,
    key: &[u8; KEY_LEN],
    claim: &[u8],
    now: u64,
) -> Result<Device, Refusal> {
    let id = device_id(key);
    let encoded = STANDARD.encode(key);
    let known = store.devices.iter_mut().find(|d| d.public_key == encoded);
    if let Some(dev) = known {
        if dev.revoked_at.is_some() {
            return Err(Refusal::Revoked { device: id });
        }
        // A phone may resend its spent claim on every connect, so a claim
        // that redeems nothing is not a refusal here.
        if let Ok(grant) = redeem(&mut store.offers, claim, now, &id) {
            dev.take_grant(grant);
        }
        return Ok(dev.clone());
    }
    let grant = redeem(&mut store.offers, claim, now, &id)?;
    let mut device = Device {
        id: id.clone(),
        name: claimed_name(claim).unwrap_or_else(|| format!("device-{id}")),
        public_key: encoded,
        capabilities: Vec::new(),
        scopes: whole_machine(),
        transport: Transport::Door,
        confirmed: false,
        paired_at: now,
        last_seen_at: None,
        revoked_at: None,
    };
    device.take_grant(grant);
    store.devices.push(device.clone());
    Ok(device)
}

/// A gateway handshake may remain unprivileged until the owner decides.
#[derive(Debug, Clone)]
pub enum Admission {
    Paired(Device),
    Pending {
        offer: String,
        device: String,
        attempt: u8,
        expires_at: u64,
    },
}

pub fn prepare(
    home: &AgentsHome,
    key: &[u8; KEY_LEN],
    claim: &[u8],
) -> Result<Admission, Rejection> {
    let now = now_unix();
    let id = device_id(key);
    let result = with_store(home, |store| {
        if store
            .devices
            .iter()
            .any(|d| d.id == id && d.revoked_at.is_some())
        {
            return Err("device revoked".to_string());
        }
        let parsed = serde_json::from_slice::<PairClaim>(claim).ok();
        let hash = parsed
            .and_then(|c| URL_SAFE_NO_PAD.decode(c.pair).ok())
            .map(|secret| secret_hash(&secret));
        if let Some(offer) = store
            .offers
            .iter_mut()
            .find(|o| Some(&o.secret_sha256) == hash.as_ref() && o.grant.is_some())
        {
            if offer.used_at.is_some() || offer.expires_at <= now {
                if let Some(device) = store.devices.iter().find(|d| d.id == id) {
                    return Ok(Admission::Paired(device.clone().live()));
                }
                return Err("pairing offer used or expired".to_string());
            }
            let attempts = match &offer.pending {
                Some(p) if p.device.id != id => {
                    return Err("pairing offer held by another device".to_string())
                }
                Some(p) => p.attempts + 1,
                None => 0,
            };
            if attempts >= 3 {
                offer.used_at = Some(now);
                offer.pending = None;
                return Err("pairing reconnect limit reached".to_string());
            }
            let grant = offer.grant.as_ref().expect("gateway offer");
            let device = Device {
                id: id.clone(),
                name: claimed_name(claim).unwrap_or_else(|| format!("device-{id}")),
                public_key: STANDARD.encode(key),
                capabilities: grant.capabilities.clone(),
                scopes: grant.scopes.clone(),
                transport: Transport::Gateway,
                confirmed: true,
                paired_at: now,
                last_seen_at: None,
                revoked_at: None,
            };
            offer.pending = Some(Pending {
                device,
                code: None,
                attempts,
            });
            return Ok(Admission::Pending {
                offer: offer.secret_sha256.clone(),
                device: id.clone(),
                attempt: attempts,
                expires_at: offer.expires_at,
            });
        }
        authorize(store, key, claim, now)
            .map(|d| Admission::Paired(d.live()))
            .map_err(|r| r.to_string())
    })
    .map_err(|_| Rejection("device store unavailable".into()))?;
    if let Err(reason) = &result {
        audit::record(
            home,
            &Entry::new(Transport::Gateway, "handshake")
                .device(&id)
                .refused(reason),
        );
    }
    result.map_err(Rejection)
}

pub fn record_code(
    home: &AgentsHome,
    hash: &str,
    id: &str,
    attempt: u8,
    code: &str,
) -> Result<bool, PairError> {
    with_store(home, |store| {
        let Some(offer) = store
            .offers
            .iter_mut()
            .find(|o| o.secret_sha256 == hash && o.used_at.is_none() && o.expires_at > now_unix())
        else {
            return false;
        };
        let Some(pending) = offer
            .pending
            .as_mut()
            .filter(|p| p.device.id == id && p.attempts == attempt && p.code.is_none())
        else {
            return false;
        };
        pending.code = Some(code.to_string());
        true
    })
}

pub fn confirm(home: &AgentsHome, hash: &str, id: &str, code: &str) -> Result<bool, PairError> {
    let confirmed =
        with_store(home, |store| {
            let Some(offer) = store.offers.iter_mut().find(|o| {
                o.secret_sha256 == hash && o.used_at.is_none() && o.expires_at > now_unix()
            }) else {
                return false;
            };
            let Some(pending) = offer
                .pending
                .as_ref()
                .filter(|p| p.device.id == id && p.code.as_deref() == Some(code))
            else {
                return false;
            };
            if store
                .devices
                .iter()
                .any(|d| d.id == id && d.revoked_at.is_some())
            {
                return false;
            }
            let mut device = pending.device.clone();
            if let Some(old) = store.devices.iter().find(|d| d.id == id) {
                device.name = old.name.clone();
                device.paired_at = old.paired_at;
                device.last_seen_at = old.last_seen_at;
            }
            offer.approved = Some((id.to_string(), pending.attempts));
            offer.pending = None;
            offer.used_at = Some(now_unix());
            if let Some(old) = store.devices.iter_mut().find(|d| d.id == id) {
                *old = device;
            } else {
                store.devices.push(device);
            }
            true
        })?;
    if confirmed {
        audit::record(home, &Entry::new(Transport::Gateway, "pair").device(id));
    }
    Ok(confirmed)
}

pub fn refuse(home: &AgentsHome, hash: &str) -> Result<bool, PairError> {
    let refused = with_store(home, |store| {
        let offer = store
            .offers
            .iter_mut()
            .find(|o| o.secret_sha256 == hash && o.used_at.is_none())?;
        offer.used_at = Some(now_unix());
        let id = offer.pending.take().map(|p| p.device.id);
        Some(id)
    })?;
    if let Some(id) = &refused {
        let mut entry =
            Entry::new(Transport::Gateway, "pair").refused("owner declined or pairing expired");
        if let Some(id) = id {
            entry = entry.device(id);
        }
        audit::record(home, &entry);
    }
    Ok(refused.is_some())
}

/// [`authorize`] for a listener: one handshake against the store on disk,
/// with an audit row for a refusal and for a pairing. The rejection text
/// goes to the device.
pub fn admit(
    home: &AgentsHome,
    via: Transport,
    key: &[u8; KEY_LEN],
    claim: &[u8],
) -> Result<Device, Rejection> {
    if via == Transport::Gateway {
        return match prepare(home, key, claim)? {
            Admission::Paired(device) => Ok(device),
            Admission::Pending { .. } => Err(Rejection(
                "owner confirmation required through the gateway".into(),
            )),
        };
    }
    let now = now_unix();
    let verdict = with_store(home, |s| {
        if via == Transport::Door {
            if let Ok(claim) = serde_json::from_slice::<PairClaim>(claim) {
                if let Ok(secret) = URL_SAFE_NO_PAD.decode(claim.pair.as_bytes()) {
                    let hash = secret_hash(&secret);
                    if s.offers
                        .iter()
                        .any(|offer| offer.secret_sha256 == hash && offer.grant.is_some())
                    {
                        return Err(Refusal::WrongListener {
                            device: device_id(key),
                        });
                    }
                }
            }
        }
        let before = s.devices.clone();
        authorize(s, key, claim, now).map(|dev| (!before.contains(&dev), dev))
    });
    let id = device_id(key);
    let entry = Entry::new(via, "handshake").device(&id);
    match verdict {
        Ok(Ok((paired, dev))) => {
            if paired {
                audit::record(home, &Entry::new(via, "pair").device(&id));
            }
            Ok(dev.live())
        }
        Ok(Err(refusal)) => {
            audit::record(home, &entry.refused(&refusal.to_string()));
            Err(Rejection(refusal.to_string()))
        }
        Err(e) => {
            eprintln!("fno remote: device store: {e}");
            Err(Rejection("device store unavailable".into()))
        }
    }
}

/// A device's current record while it is paired and unrevoked, stamping
/// `last_seen_at`. A listener reads this per request, so a revoke or a
/// narrower grant reaches an open session. An unreadable store reads as
/// not live.
pub fn live_device(home: &AgentsHome, id: &str, now: u64) -> Option<Device> {
    let read = with_store(home, |s| {
        let dev = s
            .devices
            .iter_mut()
            .find(|d| d.id == id && d.revoked_at.is_none())?;
        if dev
            .last_seen_at
            .is_none_or(|at| at.saturating_add(SEEN_STAMP_SECS) <= now)
        {
            dev.last_seen_at = Some(now);
        }
        Some(dev.clone().live())
    });
    match read {
        Ok(dev) => dev,
        Err(e) => {
            eprintln!("fno remote: device store: {e}");
            None
        }
    }
}

/// Run `f` on the device store under the remote lock, writing it back
/// when `f` changed it.
pub fn with_store<R>(
    home: &AgentsHome,
    f: impl FnOnce(&mut DeviceStore) -> R,
) -> Result<R, PairError> {
    let _lock = lock_remote(home)?;
    let path = home.remote_devices_json();
    let before: DeviceStore = match read_private(&path)? {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(|e| PairError::Corrupt {
            path: path.display().to_string(),
            detail: e.to_string(),
        })?,
        None => DeviceStore::default(),
    };
    let mut store = before.clone();
    let out = f(&mut store);
    if store != before {
        let body = serde_json::to_vec_pretty(&store).expect("device store serializes");
        write_private(&path, &body)?;
    }
    Ok(out)
}

/// A fresh offer: its URL and expiry. The secret leaves this process only
/// inside the URL.
pub struct Ticket {
    pub offer: String,
    pub url: String,
    pub expires_at: u64,
}

/// Where an offer sends its device.
pub struct Endpoint<'a> {
    pub host: &'a str,
    pub port: u16,
    /// The gateway's path and the grant the device inherits. None is the
    /// door.
    pub gateway: Option<(&'a str, Grant)>,
}

/// Mint an offer for `at` that lives `ttl_secs`.
pub fn new_offer(
    home: &AgentsHome,
    at: Endpoint<'_>,
    ttl_secs: u64,
    now: u64,
) -> Result<Ticket, PairError> {
    let Endpoint {
        host,
        port,
        gateway,
    } = at;
    let (path, grant) = gateway.unzip();
    let path = path.unwrap_or_default();
    let daemon = load_or_create_daemon_key(home)?;
    let mut secret = [0u8; SECRET_LEN];
    getrandom::fill(&mut secret).map_err(|e| PairError::Random(e.to_string()))?;
    let expires_at = now + ttl_secs;
    with_store(home, |store| {
        store.offers.retain(|o| {
            let ended = o.used_at.unwrap_or(o.expires_at).min(o.expires_at);
            ended + OFFER_KEEP_SECS > now
        });
        store.offers.push(Offer {
            secret_sha256: secret_hash(&secret),
            pending: None,
            approved: None,
            expires_at,
            used_at: None,
            grant,
        });
    })?;
    let via = if path.is_empty() {
        Transport::Door
    } else {
        Transport::Gateway
    };
    audit::record(home, &Entry::new(via, "offer"));
    let mut blob = Vec::with_capacity(KEY_LEN + SECRET_LEN + 8);
    blob.extend_from_slice(&daemon.public);
    blob.extend_from_slice(&secret);
    blob.extend_from_slice(&expires_at.to_be_bytes());
    Ok(Ticket {
        offer: secret_hash(&secret),
        url: format!(
            "{OFFER_SCHEME}{host}:{port}{path}#{}",
            URL_SAFE_NO_PAD.encode(blob)
        ),
        expires_at,
    })
}

/// An offer URL, read back: what a device scans.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedOffer {
    pub host: String,
    pub port: u16,
    /// The gateway's path with its leading slash; empty for a door offer.
    pub path: String,
    pub daemon_public: [u8; KEY_LEN],
    pub secret: [u8; SECRET_LEN],
    pub expires_at: u64,
}

impl ParsedOffer {
    /// The msg1 claim a new device sends with this offer.
    pub fn claim(&self, name: &str) -> Vec<u8> {
        serde_json::to_vec(&PairClaim {
            pair: URL_SAFE_NO_PAD.encode(self.secret),
            name: Some(name.to_string()),
        })
        .expect("claim serializes")
    }
}

/// Parse an offer URL.
pub fn parse_offer(url: &str) -> Result<ParsedOffer, PairError> {
    let bad = |m: &str| PairError::BadOffer(m.to_string());
    let rest = url
        .strip_prefix(OFFER_SCHEME)
        .ok_or_else(|| bad("not a fno-remote:// url"))?;
    let (addr, frag) = rest.split_once('#').ok_or_else(|| bad("no # fragment"))?;
    let (addr, path) = addr.split_at(addr.find('/').unwrap_or(addr.len()));
    let (host, port) = addr.rsplit_once(':').ok_or_else(|| bad("no :port"))?;
    let port: u16 = port.parse().map_err(|_| bad("port is not a number"))?;
    let blob = URL_SAFE_NO_PAD
        .decode(frag.as_bytes())
        .map_err(|_| bad("fragment is not base64url"))?;
    let short = || bad("fragment is not 72 bytes");
    let (key, rest) = blob.split_first_chunk::<KEY_LEN>().ok_or_else(short)?;
    let (secret, expiry) = rest.split_first_chunk::<SECRET_LEN>().ok_or_else(short)?;
    let expiry: [u8; 8] = expiry.try_into().map_err(|_| short())?;
    Ok(ParsedOffer {
        host: host.to_string(),
        port,
        path: path.to_string(),
        daemon_public: *key,
        secret: *secret,
        expires_at: u64::from_be_bytes(expiry),
    })
}

/// Mark a device revoked. False when no live device has that id.
pub fn revoke(home: &AgentsHome, id: &str, now: u64) -> Result<bool, PairError> {
    let via = with_store(home, |store| {
        let dev = store
            .devices
            .iter_mut()
            .find(|d| d.id == id && d.revoked_at.is_none())?;
        dev.revoked_at = Some(now);
        Some(dev.transport)
    })?;
    if let Some(via) = via {
        audit::record(home, &Entry::new(via, "revoke").device(id));
    }
    Ok(via.is_some())
}

/// The offer URL as a terminal QR, light modules drawn dark so it scans on
/// a dark terminal.
pub fn render_qr(url: &str) -> Option<String> {
    use qrcode::render::unicode::Dense1x2;
    let code = qrcode::QrCode::new(url.as_bytes()).ok()?;
    Some(
        code.render::<Dense1x2>()
            .dark_color(Dense1x2::Light)
            .light_color(Dense1x2::Dark)
            .quiet_zone(true)
            .build(),
    )
}

#[cfg(test)]
#[path = "pairing_tests.rs"]
mod tests;
