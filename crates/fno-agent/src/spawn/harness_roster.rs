//! `fno-agent harness-roster`: the daemon-free JSON read of the one harness
//! roster. The wheel's front door proxied this instead of carrying a tuple
//! copy of `provider::KNOWN_HARNESSES`; the parity gate parses the same
//! const out of the Rust source, so a name added in Rust alone reaches
//! every reader.
//!
//! Transport-only and unregistered in `ALL_CLIENT_ACTIONS` (the shrink law,
//! d-fe66560a, allows no new client action): every caller reaches it through
//! `resolve_binary`, like `sync-canonical`.

use crate::client_commands::to_python_json;
use crate::harness_capabilities::HarnessContract;
use crate::provider::{KNOWN_HARNESSES, KNOWN_PROVIDERS};
use serde_json::json;

/// Takes no arguments and starts nothing; the roster is a compile-time const.
pub fn run_harness_roster(rest: &[String]) -> i32 {
    if let Some(arg) = rest.first() {
        eprintln!("fno-agent: harness-roster takes no arguments (got: {arg})");
        return 2;
    }
    println!("{}", to_python_json(&roster_json()));
    0
}

/// The thread-seam set, derived from the bundled contract: a row whose
/// `features.spawn.state` reads `native` seats on the seam with no other
/// edit, the same answer Python's harness_map.thread_seatable derives from
/// the same TOML. Roster order, so the rendered accept list is stable across
/// contract edits.
fn spawn_set(contract: &HarnessContract) -> Vec<&'static str> {
    KNOWN_HARNESSES
        .iter()
        .copied()
        .filter(|name| {
            contract
                .harness
                .get(*name)
                .and_then(|caps| caps.features.get("spawn"))
                .is_some_and(|claim| claim.state == "native")
        })
        .collect()
}

fn roster_json() -> serde_json::Value {
    let contract = HarnessContract::packaged().expect("bundled contract parses");
    let spawn = spawn_set(&contract);
    json!({ "known": KNOWN_HARNESSES, "providers": KNOWN_PROVIDERS, "spawn": spawn })
}

#[cfg(test)]
#[path = "harness_roster_tests.rs"]
mod tests;
