//! The spawn door's PR-watch liveness probe: one warning line, never a refusal.
//!
//! The lead skill asks for a pr-watch check at titling and in the once-pass
//! checklist (`skills/lead/references/once.md`), so nothing re-checks
//! liveness per dispatch: a lead can send a worker while the watcher is
//! down, and the PR the worker opens settles green with no settle mail and
//! no merge. This probe reads the same gather `pr-watch status` uses and
//! prints one stderr line naming the repair. A dead watcher must never
//! block a dispatch.

use crate::gate::pr_watch::status::{
    gather, launch_agents_dir, leg_facts, tick_watermarks, verdict, Verdict,
};
use serde_json::Value;

/// The verdict words that mean down: absent, loaded but broken, or up and
/// delivering nothing. `disabled` is a deliberate config off and stays
/// silent, as do `healthy` and `healthy-pending`.
pub(crate) fn watcher_is_down(word: &str) -> bool {
    matches!(word, "dead" | "wedged" | "unhealthy")
}

/// The one warning line. A dead or wedged watcher delivers nothing, so the
/// settle-mail claim holds. `dead` names the repair the setup wizard itself
/// runs (`fno-agent pr-watch install --ensure`, setup_run.rs). An unhealthy
/// watcher is up: only a PR-lane cut can strand a settle, and a fleet-tail
/// streak cannot. Every other word names the verdict's own fix.
fn warning_line(v: &Verdict) -> String {
    let (word, detail) = (&v.word, &v.detail);
    let fix = v.fix.as_deref().unwrap_or("fno agent session status");
    let claim = "a PR this worker opens can settle green with no settle mail and no merge";
    match word.as_str() {
        "dead" => format!(
            "fno agent spawn: pr-watch {word} ({detail}); {claim}. Repair: \
             `fno-agent pr-watch install --ensure`."
        ),
        "wedged" => {
            format!("fno agent spawn: pr-watch {word} ({detail}); {claim}. Repair: `{fix}`.")
        }
        "unhealthy" if v.pr_lane_cut => format!(
            "fno agent spawn: pr-watch {word} ({detail}); a PR this worker opens \
             may settle late until the cut clears. Next step: `{fix}`."
        ),
        _ => format!("fno agent spawn: pr-watch {word} ({detail}). Next step: `{fix}`."),
    }
}

/// The probe the client spawn intercept runs: the payload is the repo's own
/// code-payload definition, the same gate the codex git-grant refusal uses,
/// so a dispatch-command-prefix message or a node-bearing spawn reads the
/// watcher and warns when it is down. Any other payload skips the read and
/// pays no launchctl subprocess.
pub fn probe_client_spawn(params: &Value) {
    let message = params
        .pointer("/message")
        .and_then(Value::as_str)
        .unwrap_or("");
    let node_present = params.pointer("/node").and_then(Value::as_str).is_some();
    warn_if_watcher_down(message, node_present);
}

/// One probe per dispatch: classify, read the verdict, warn once.
fn warn_if_watcher_down(message: &str, node_present: bool) {
    if !crate::pane_spawn::codex::is_code_payload(message) && !node_present {
        return;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let launch = launch_agents_dir();
    let inp = gather(&cwd, &launch);
    let marks = tick_watermarks(&inp.events);
    let leg = leg_facts(&inp);
    let v = verdict(&inp, &marks, &leg);
    if watcher_is_down(&v.word) {
        eprintln!("{}", warning_line(&v));
    }
}

#[cfg(test)]
#[path = "watcher_probe_tests.rs"]
mod tests;
