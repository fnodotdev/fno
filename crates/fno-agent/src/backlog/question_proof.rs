//! The sending machine's proof on a question bus row.
//!
//! Every row the question bus applies from another machine is sealed with
//! that machine's key and opened against the confirmed pins. A row that does
//! not open changes nothing and waits. [`waiting`] says what waits and what
//! to do about it. A proof shows the machine, never the user.
//!
//! Opening never pins: it reads the pins and verifies, and no more.

use crate::machine_key::{fingerprint, verify, MachineKey, Trusted};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const TAG: &str = "fno-question-bus-v1";

/// The most waiting lines one status file holds.
const MAX_WAITING: usize = 10;

/// The most unknown machines one line names.
const NAMED_HOSTS: usize = 3;

#[derive(Serialize, Deserialize)]
struct Proof {
    signer: String,
    key: String,
    sig: String,
}

/// The bytes a proof covers: the tag, the row kind, then every column the
/// receiver acts on. A JSON array, so no field bleeds into the next.
fn signed_bytes(kind: &str, fields: &[Value]) -> Vec<u8> {
    let mut all = vec![json!(TAG), json!(kind)];
    all.extend_from_slice(fields);
    Value::Array(all).to_string().into_bytes()
}

/// The proof column for a row of `kind`. Ed25519 signs the same bytes the
/// same way each time, so an unchanged row seals to the same text.
pub(crate) fn seal(key: &MachineKey, signer: &str, kind: &str, fields: &[Value]) -> String {
    let proof = Proof {
        signer: signer.to_string(),
        key: key.public_key(),
        sig: key.sign(&signed_bytes(kind, fields)),
    };
    serde_json::to_string(&proof).unwrap_or_default()
}

/// Why a row waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Held {
    /// The user removed this machine. Its rows are not listed.
    Forgotten,
    /// No confirmed pin admits it.
    Unknown {
        host: String,
        fingerprint: Option<String>,
    },
    /// A known machine sent it without a proof.
    NoProof {
        host: String,
    },
    /// A known machine's label, under another key.
    ChangedKey {
        host: String,
    },
    BadSignature {
        host: String,
    },
    /// Nothing names the machine this row must come from.
    NoHost,
    /// A confirmed machine signed a row that names another one.
    WrongHost {
        signer: String,
        host: String,
    },
}

/// Whether the row of `kind` with `fields` applies. `hosts` are the hosts the
/// row and the local copy name: each must be pinned to the signing key, or
/// begin with a signer label pinned to it.
pub(crate) fn open(
    view: &Trusted,
    proof: Option<&str>,
    kind: &str,
    fields: &[Value],
    hosts: &[&str],
) -> Result<(), Held> {
    if hosts.is_empty() {
        return Err(Held::NoHost);
    }
    if hosts.iter().any(|host| view.forgotten(host)) {
        return Err(Held::Forgotten);
    }
    let named = hosts.first().copied().unwrap_or_default();
    let Some(proof) = proof.and_then(|text| serde_json::from_str::<Proof>(text).ok()) else {
        return Err(if view.confirmed_host(named) {
            Held::NoProof { host: named.into() }
        } else {
            Held::Unknown {
                host: named.into(),
                fingerprint: None,
            }
        });
    };
    if view.forgotten(&proof.signer) {
        return Err(Held::Forgotten);
    }
    let unknown = Held::Unknown {
        host: proof.signer.clone(),
        fingerprint: Some(fingerprint(&proof.key)),
    };
    if view
        .pin_of(&proof.signer)
        .is_some_and(|pinned| pinned != proof.key)
    {
        return Err(if view.confirmed_host(&proof.signer) {
            Held::ChangedKey { host: proof.signer }
        } else {
            unknown
        });
    }
    if !view.confirmed_key(&proof.key) {
        return Err(unknown);
    }
    if !verify(&proof.key, &signed_bytes(kind, fields), &proof.sig) {
        return Err(Held::BadSignature { host: proof.signer });
    }
    for host in hosts {
        if view.pin_of(host) == Some(proof.key.as_str()) {
            continue;
        }
        // A dotted name is the signer's when its first part is the signer.
        if host.split('.').next() != Some(proof.signer.as_str()) {
            return Err(Held::WrongHost {
                signer: proof.signer,
                host: (*host).to_string(),
            });
        }
        // The signature does not cover the label, so the pins must.
        if view.pin_of(&proof.signer) != Some(proof.key.as_str()) {
            return Err(unknown);
        }
    }
    Ok(())
}

/// One thing that waits: the key a notice is remembered by, and its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Waiting {
    pub key: String,
    pub line: String,
}

/// Whether `host` may stand in text a person or an agent pastes into a shell.
fn readable(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 64
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub(crate) fn shown(host: &str) -> &str {
    if readable(host) {
        host
    } else {
        "a machine with an unreadable name"
    }
}

fn rows(count: usize) -> String {
    match count {
        1 => "1 question row".to_string(),
        n => format!("{n} question rows"),
    }
}

fn unknown_line(count: usize, hosts: &BTreeMap<String, Option<String>>) -> String {
    let named: Vec<(&String, &Option<String>)> = hosts.iter().take(NAMED_HOSTS).collect();
    let list: Vec<String> = named
        .iter()
        .map(|(host, key)| match key {
            Some(key) => format!("{} (key {key})", shown(host)),
            None => format!("{} (no key)", shown(host)),
        })
        .collect();
    let more = match hosts.len() - named.len() {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    let from = if hosts.len() == 1 {
        "an unknown machine"
    } else {
        "unknown machines"
    };
    let mut line = format!(
        "{} from {from}: {}{more}. Nothing was applied.",
        rows(count),
        list.join(", ")
    );
    if !named.iter().any(|(host, _)| readable(host)) {
        return line;
    }
    if named.iter().all(|(_, key)| key.is_none()) {
        line.push_str(" If that is your Mac, update fno there first.");
    }
    let target = match hosts.keys().next() {
        Some(host) if hosts.len() == 1 => host.as_str(),
        _ => "<host>",
    };
    line.push_str(&format!(
        " Pin one only if you added that machine: run \"fno-agent mail-remote key show\" there, \
         then \"fno-agent mail-remote key pin {target} <the key it printed>\" here."
    ));
    line
}

/// What waits, one line per unknown-machine group and per known machine and
/// reason. All unknown machines share one line, whatever hosts they name.
pub(crate) fn waiting(held: &[Held]) -> Vec<Waiting> {
    let mut unknown: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut unknown_rows = 0;
    let mut known: BTreeMap<(&str, &str, &str), usize> = BTreeMap::new();
    for why in held {
        match why {
            Held::Forgotten | Held::NoHost => {}
            Held::Unknown { host, fingerprint } => {
                unknown_rows += 1;
                let key = unknown.entry(host.clone()).or_default();
                if key.is_none() {
                    key.clone_from(fingerprint);
                }
            }
            Held::NoProof { host } => {
                *known.entry(("no-proof", host.as_str(), "")).or_default() += 1
            }
            Held::ChangedKey { host } => {
                *known.entry(("changed-key", host.as_str(), "")).or_default() += 1
            }
            Held::BadSignature { host } => {
                *known
                    .entry(("bad-signature", host.as_str(), ""))
                    .or_default() += 1
            }
            Held::WrongHost { signer, host } => {
                *known
                    .entry(("wrong-host", signer.as_str(), host.as_str()))
                    .or_default() += 1
            }
        }
    }
    let mut out = Vec::new();
    if unknown_rows > 0 {
        out.push(Waiting {
            key: "unknown".into(),
            line: unknown_line(unknown_rows, &unknown),
        });
    }
    for ((reason, host, other), count) in known {
        let (name, count) = (shown(host), rows(count));
        let line = match reason {
            "no-proof" => format!(
                "{name} sent {count} with no proof. Nothing was applied. If that is your Mac, \
                 update fno there."
            ),
            "changed-key" => format!(
                "{name} sent {count} under a key other than the one confirmed here. Nothing was \
                 applied. If you changed that Mac's key, run \"fno-agent mail-remote key show\" \
                 there and pin the key it printed here. If you did not, pin nothing."
            ),
            "bad-signature" => format!(
                "{name} sent {count} whose signature does not verify. Nothing was applied. Pin \
                 nothing for them. Update fno on that Mac; if they keep coming, check who can \
                 write the shared store."
            ),
            _ => {
                let mut line = format!(
                    "{name} signed {count} naming {}. Nothing was applied.",
                    shown(other)
                );
                if readable(host) && readable(other) {
                    line.push_str(&format!(
                        " If {other} is that Mac's earlier name, run \"fno-agent mail-remote key \
                         show\" there and pin {other} to the key it printed here."
                    ));
                }
                line
            }
        };
        out.push(Waiting {
            key: format!("{reason}:{host}:{other}"),
            line,
        });
    }
    if out.len() > MAX_WAITING {
        let rest = out.len() - (MAX_WAITING - 1);
        out.truncate(MAX_WAITING - 1);
        out.push(Waiting {
            key: "more".into(),
            line: format!("{rest} more groups of question rows wait."),
        });
    }
    out
}
