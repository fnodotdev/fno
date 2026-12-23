//! `fno config remote pair`, `devices` and `revoke`. The store, its lock and
//! its audit rows are `fno_agent::remote::pairing`; this file reads and
//! prints.

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use fno_agent::paths::AgentsHome;
use fno_agent::remote::grant::{Capability, Grant, Scope};
use fno_agent::remote::pairing::{self, Device, Endpoint, Transport};
use serde::Serialize;

use super::tailnet::Tailnet;
use crate::serve::gateway_link::PATH;

/// The port the tailnet name answers HTTPS on.
const HTTPS_PORT: u16 = 443;

#[derive(clap::Args)]
pub struct PairArgs {
    /// What the device may do; repeat or separate with commas. Observe,
    /// message, answer, launch, terminal and approve are supported by the gateway.
    /// Terminal permits arbitrary typing. Approve never grants a thread permission ask.
    #[arg(long = "grant", value_delimiter = ',', default_value = "observe")]
    capabilities: Vec<Capability>,
    /// Where: *, project:<id or repo root>, folder:<path> or
    /// session:<mux session>; repeat for more.
    #[arg(long = "scope", default_value = "*")]
    scopes: Vec<Scope>,
    /// How long the code works.
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u64).range(1..=60))]
    ttl_minutes: u64,
}

fn fail(e: impl std::fmt::Display) -> i32 {
    eprintln!("fno config remote: {e}");
    1
}

static PAIR_INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn interrupt_pair(_: libc::c_int) {
    PAIR_INTERRUPTED.store(true, Ordering::SeqCst);
}

struct PairSignals(Vec<(libc::c_int, libc::sighandler_t)>);

impl PairSignals {
    fn install() -> std::io::Result<Self> {
        PAIR_INTERRUPTED.store(false, Ordering::SeqCst);
        let mut guard = Self(Vec::new());
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: this handler only stores to an atomic.
            let old =
                unsafe { libc::signal(signal, interrupt_pair as *const () as libc::sighandler_t) };
            if old == libc::SIG_ERR {
                return Err(std::io::Error::last_os_error());
            }
            guard.0.push((signal, old));
        }
        Ok(guard)
    }
}

impl Drop for PairSignals {
    fn drop(&mut self) {
        for (signal, previous) in &self.0 {
            // SAFETY: restore the disposition returned by signal for this signal.
            unsafe { libc::signal(*signal, *previous) };
        }
    }
}

struct OpenOffer<'a> {
    home: &'a AgentsHome,
    hash: &'a str,
}

impl Drop for OpenOffer<'_> {
    fn drop(&mut self) {
        if let Err(error) = pairing::refuse(self.home, self.hash) {
            eprintln!("fno config remote: could not close pairing offer: {error}");
        }
    }
}

/// Mint one offer and show it. The offer holds a one-time secret, so it goes
/// to a person's terminal and nowhere else: piped output lands in
/// transcripts and logs.
pub fn pair(home: &AgentsHome, tailnet: &mut dyn Tailnet, args: &PairArgs) -> i32 {
    if let Err(reason) = fno_agent::remote::pairing_owner_proof() {
        return fail(reason);
    }
    if !std::io::stdout().is_terminal() {
        return fail("pair shows a one-time secret, so it needs a terminal. Run `fno config remote pair` yourself.");
    }
    let status = match tailnet.status() {
        Ok(status) => status,
        Err(e) => return fail(e),
    };
    let Some(host) = status.dns_name else {
        return fail("this machine has no tailnet name; run `fno config remote enable`");
    };
    let routed = match tailnet.routes() {
        Ok(routes) => routes.iter().any(|route| route.path == PATH),
        Err(e) => return fail(e),
    };
    if !routed {
        return fail("no device can reach this machine yet; run `fno config remote enable` first");
    }
    let _signals = match PairSignals::install() {
        Ok(signals) => signals,
        Err(e) => return fail(e),
    };
    let ticket = match offer(home, &host, args) {
        Ok(ticket) => ticket,
        Err(e) => return fail(e),
    };
    let _open_offer = OpenOffer {
        home,
        hash: &ticket.offer,
    };
    if let Some(qr) = pairing::render_qr(&ticket.url) {
        println!("{qr}");
    }
    println!("{}", ticket.url);
    println!(
        "One use, valid {} minutes. The device must be on this tailnet.",
        args.ttl_minutes
    );
    await_owner_confirmation(home, &ticket)
}

fn await_owner_confirmation(home: &AgentsHome, ticket: &pairing::Ticket) -> i32 {
    loop {
        if PAIR_INTERRUPTED.load(Ordering::SeqCst) {
            return fail("pairing cancelled");
        }
        if pairing::now_unix() >= ticket.expires_at {
            if let Err(error) = pairing::refuse(home, &ticket.offer) {
                eprintln!("fno config remote: could not close expired pairing offer: {error}");
            }
            return fail("pairing offer expired");
        }
        let pending = match pairing::with_store(home, |s| {
            s.offers
                .iter()
                .find(|o| o.secret_sha256 == ticket.offer)
                .and_then(|o| o.pending.clone())
        }) {
            Ok(pending) => pending,
            Err(e) => return fail(e),
        };
        if let Some(pending) = pending.filter(|p| p.code.is_some()) {
            let code = pending.code.as_deref().expect("code present");
            if let Err(e) = clear_pending_input(libc::STDIN_FILENO) {
                return fail(e);
            }
            print!("{}", confirmation_prompt(&pending, code));
            if let Err(e) = std::io::stdout().flush() {
                return fail(e);
            }
            let (send, receive) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut answer = String::new();
                let result = std::io::stdin().read_line(&mut answer).map(|_| answer);
                if send.send(result).is_err() {
                    eprintln!(
                        "fno config remote: pairing input arrived after the confirmation ended"
                    );
                }
            });
            let yes = loop {
                if PAIR_INTERRUPTED.load(Ordering::SeqCst)
                    || pairing::now_unix() >= ticket.expires_at
                {
                    break false;
                }
                match receive.recv_timeout(Duration::from_millis(100)) {
                    Ok(Ok(answer)) => break answer.trim().eq_ignore_ascii_case("y"),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    _ => break false,
                }
            };
            if yes {
                return match pairing::confirm(home, &ticket.offer, &pending.device.id, code) {
                    Ok(true) => {
                        println!("Paired device {}.", pending.device.id);
                        0
                    }
                    Ok(false) => fail("pairing changed or expired"),
                    Err(e) => fail(e),
                };
            }
            return match pairing::refuse(home, &ticket.offer) {
                Ok(_) => fail("pairing refused"),
                Err(e) => fail(e),
            };
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

fn clear_pending_input(fd: libc::c_int) -> std::io::Result<()> {
    // SAFETY: tcflush only discards unread input on the supplied terminal descriptor.
    if unsafe { libc::tcflush(fd, libc::TCIFLUSH) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn confirmation_prompt(pending: &pairing::Pending, code: &str) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    writeln!(
        text,
        "Unverified device name: {}\nDevice: {}\nComparison code: {}",
        pending.device.name, pending.device.id, code
    )
    .expect("string write");
    for capability in &pending.device.capabilities {
        let description = match capability {
            Capability::Observe => "read sessions, chat, fleet and HQ",
            Capability::Answer => "answer questions",
            Capability::Message => "send messages to agents",
            Capability::Launch => "start and stop agents",
            Capability::Terminal => "type into terminals",
            Capability::Approve => "answer permission prompts",
            Capability::ManageDevices => "pair and revoke devices",
        };
        writeln!(text, "Capability: {} ({description})", capability.word()).expect("string write");
    }
    for scope in &pending.device.scopes {
        writeln!(text, "Scope: {scope}").expect("string write");
    }
    if pending.device.capabilities.contains(&Capability::Terminal) {
        writeln!(
            text,
            "This device can type anything, including answers to prompts."
        )
        .expect("string write");
    }
    writeln!(
        text,
        "Compare this code with the device. Allow pairing? [y/N]"
    )
    .expect("string write");
    text
}

fn offer(
    home: &AgentsHome,
    host: &str,
    args: &PairArgs,
) -> Result<pairing::Ticket, pairing::PairError> {
    let grant = Grant {
        capabilities: args.capabilities.clone(),
        scopes: args.scopes.clone(),
    };
    let at = Endpoint {
        host,
        port: HTTPS_PORT,
        gateway: Some((PATH, grant)),
    };
    pairing::new_offer(home, at, args.ttl_minutes * 60, pairing::now_unix())
}

/// One device as `devices` shows it. The key stays in the store.
#[derive(Debug, Serialize)]
struct Shown {
    confirmed: bool,
    id: String,
    name: String,
    capabilities: Vec<Capability>,
    scopes: Vec<Scope>,
    transport: Transport,
    paired_at: u64,
    last_seen_at: Option<u64>,
    revoked_at: Option<u64>,
}

impl From<Device> for Shown {
    fn from(d: Device) -> Self {
        let d = d.live();
        Self {
            confirmed: d.confirmed,
            id: d.id,
            name: d.name,
            capabilities: d.capabilities,
            scopes: d.scopes,
            transport: d.transport,
            paired_at: d.paired_at,
            last_seen_at: d.last_seen_at,
            revoked_at: d.revoked_at,
        }
    }
}

impl Shown {
    fn line(&self, now: u64) -> String {
        let ago = |at: u64| {
            let secs = now.saturating_sub(at);
            match secs {
                0..=59 => format!("{secs}s ago"),
                60..=3_599 => format!("{}m ago", secs / 60),
                3_600..=86_399 => format!("{}h ago", secs / 3_600),
                _ => format!("{}d ago", secs / 86_400),
            }
        };
        let may = match self.capabilities.as_slice() {
            // A door-paired phone: the door's four reads, no gateway.
            [] => "fleet reads through the old door only".to_string(),
            some => some.iter().map(|c| c.word()).collect::<Vec<_>>().join(","),
        };
        let scopes: Vec<String> = self.scopes.iter().map(Scope::to_string).collect();
        let seen = match (self.revoked_at, self.last_seen_at) {
            (Some(at), _) => format!("revoked {}", ago(at)),
            (None, Some(at)) => format!("seen {}", ago(at)),
            (None, None) => "not seen yet".to_string(),
        };
        let confirmation = if self.confirmed {
            "confirmed"
        } else {
            "unconfirmed; pair again to confirm"
        };
        format!(
            "{}  {}  {may}  {}  paired {}  {seen}  {confirmation}",
            self.id,
            self.name,
            scopes.join(","),
            ago(self.paired_at)
        )
    }
}

fn shown(home: &AgentsHome) -> Result<Vec<Shown>, pairing::PairError> {
    let devices = pairing::with_store(home, |s| s.devices.clone())?;
    Ok(devices.into_iter().map(Shown::from).collect())
}

/// `fno config remote devices`.
pub fn list(home: &AgentsHome, json: bool) -> i32 {
    let devices = match shown(home) {
        Ok(devices) => devices,
        Err(e) => return fail(e),
    };
    if json {
        println!(
            "{}",
            serde_json::to_string(&devices).expect("devices serialize")
        );
        return 0;
    }
    if devices.is_empty() {
        println!("no paired devices; `fno config remote pair` pairs one");
    }
    let now = pairing::now_unix();
    for device in devices {
        println!("{}", device.line(now));
    }
    0
}

/// `fno config remote revoke <id>`.
pub fn revoke(home: &AgentsHome, id: &str) -> i32 {
    match pairing::revoke(home, id, pairing::now_unix()) {
        Ok(true) => {
            println!("revoked {id}");
            0
        }
        Ok(false) => fail(format!(
            "no live device has id {id}; `fno config remote devices` lists them"
        )),
        Err(e) => fail(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use fno_agent::remote::channel;

    #[derive(Parser)]
    struct Pair {
        #[command(flatten)]
        args: PairArgs,
    }

    #[test]
    fn confirmation_discards_typed_ahead_approval_on_a_real_terminal() {
        use std::io::{Read, Write};
        use std::os::fd::{AsRawFd, FromRawFd};
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty initializes both descriptor outputs; optional settings are null.
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            },
            0
        );
        // SAFETY: each newly opened descriptor has exactly one owning File.
        let (mut master, mut slave) = unsafe {
            (
                std::fs::File::from_raw_fd(master),
                std::fs::File::from_raw_fd(slave),
            )
        };
        master.write_all(b"y\n").unwrap();
        let mut ready = libc::pollfd {
            fd: slave.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: ready points to one initialized pollfd.
        assert_eq!(unsafe { libc::poll(&mut ready, 1, 1000) }, 1);
        clear_pending_input(slave.as_raw_fd()).unwrap();
        // SAFETY: same live pollfd, nonblocking readiness check after discard.
        assert_eq!(unsafe { libc::poll(&mut ready, 1, 0) }, 0);
        master.write_all(b"n\n").unwrap();
        // SAFETY: wait at most one second for the fresh canonical input line.
        assert_eq!(unsafe { libc::poll(&mut ready, 1, 1000) }, 1);
        let mut answer = [0; 2];
        slave.read_exact(&mut answer).unwrap();
        assert_eq!(&answer, b"n\n");
        assert!(clear_pending_input(-1).is_err());
    }

    #[test]
    fn pairing_unattended_refuses_before_creating_offer() {
        assert!(
            fno_agent::remote::pairing_owner_proof().is_err(),
            "test must run unattended"
        );
        let dir = tempfile::tempdir().unwrap();
        let home = AgentsHome::at(dir.path().join("agents"));
        let args = Pair::try_parse_from(["pair"]).unwrap().args;
        let mut tailnet = super::super::tailnet::FakeTailnet::up("mac.tail1.ts.net");
        assert_eq!(pair(&home, &mut tailnet, &args), 1);
        assert!(!home.remote_devices_json().exists());
    }

    #[test]
    fn pairing_prompt_names_unverified_device_grant_and_default_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let home = AgentsHome::at(dir.path().join("agents"));
        let args = Pair::try_parse_from([
            "pair",
            "--grant",
            "terminal,observe",
            "--scope",
            "session:main",
        ])
        .unwrap()
        .args;
        let ticket = offer(&home, "mac.tail1.ts.net", &args).unwrap();
        let key = channel::generate_keypair().unwrap().public;
        let claim = pairing::parse_offer(&ticket.url).unwrap().claim("phone");
        pairing::prepare(&home, &key, &claim).unwrap();
        let pending = pairing::with_store(&home, |s| s.offers.first().unwrap().pending.clone())
            .unwrap()
            .unwrap();
        let prompt = confirmation_prompt(&pending, "123456");
        for expected in [
            "Unverified device name: phone",
            &pairing::device_id(&key),
            "123456",
            "read sessions, chat, fleet and HQ",
            "session:main",
            "type anything, including answers to prompts",
            "[y/N]",
        ] {
            assert!(prompt.contains(expected), "missing {expected}");
        }
    }

    // The grant a person types on `pair` is the grant the device's row
    // carries, and `devices` shows every field but the key.
    #[test]
    fn a_device_carries_the_grant_its_offer_named() {
        let dir = tempfile::tempdir().unwrap();
        let home = AgentsHome::at(dir.path().join("agents"));
        let typed = [
            "pair",
            "--grant",
            "observe,message",
            "--scope",
            "project:fno",
        ];
        let args = Pair::try_parse_from(typed).unwrap().args;
        let ticket = offer(&home, "mac.tail1.ts.net", &args).unwrap();
        assert!(ticket
            .url
            .starts_with("fno-remote://mac.tail1.ts.net:443/gateway#"));
        let claim = pairing::parse_offer(&ticket.url).unwrap().claim("tab");
        let key = channel::generate_keypair().unwrap().public;
        pairing::prepare(&home, &key, &claim).unwrap();
        let id = pairing::device_id(&key);
        assert!(pairing::record_code(&home, &ticket.offer, &id, 0, "123456").unwrap());
        assert!(pairing::confirm(&home, &ticket.offer, &id, "123456").unwrap());

        let rows = serde_json::to_value(shown(&home).unwrap()).unwrap();
        let paired_at = rows.pointer("/0/paired_at").cloned();
        assert_eq!(
            rows,
            serde_json::json!([{
                "id": pairing::device_id(&key),
                "name": "tab",
                "confirmed": true,
                "capabilities": ["observe", "message"],
                "scopes": ["project:fno"],
                "transport": "gateway",
                "paired_at": paired_at,
                "last_seen_at": null,
                "revoked_at": null,
            }])
        );

        let plain = Pair::try_parse_from(["pair"]).unwrap().args;
        assert_eq!(plain.capabilities, [Capability::Observe]);
        assert_eq!(plain.scopes, [Scope::All]);
        assert!(Pair::try_parse_from(["pair", "--grant", "root"]).is_err());
        let stored = pairing::with_store(&home, |store| {
            let device = store.devices.first_mut().unwrap();
            device.confirmed = false;
            device.capabilities.push(Capability::Terminal);
            device.last_seen_at = Some(7);
            store.clone()
        })
        .unwrap();
        let displayed = shown(&home).unwrap();
        assert_eq!(
            displayed.first().unwrap().capabilities,
            [Capability::Observe]
        );
        assert!(!displayed.first().unwrap().confirmed);
        assert!(displayed
            .first()
            .unwrap()
            .line(8)
            .contains("unconfirmed; pair again to confirm"));
        assert_eq!(
            serde_json::to_value(&displayed)
                .unwrap()
                .pointer("/0/confirmed"),
            Some(&serde_json::json!(false))
        );
        assert_eq!(
            pairing::with_store(&home, |store| store.clone()).unwrap(),
            stored
        );
    }
}
