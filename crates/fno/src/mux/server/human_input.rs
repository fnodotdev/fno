//! What did a human type into a pane? At its one human-keystroke choke point
//! (`CoreMsg::Input`), the mux writes `human_touch` telemetry and the
//! `operator_submit` / `operator_typing` witnesses.
//! Machine transports (pane send, control.sock mail, codex turn/start)
//! never reach that arm, so a row here is the positive marker that a
//! person typed.

use std::collections::HashMap;
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::Ordering;
#[cfg(test)]
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::Core;

/// At most one `human_touch(inject)` per pane per window: the first keystroke
/// of a burst means "operator started steering this pane".
/// ponytail: fixed 5s window; tune only if real bursts split.
const TOUCH_COALESCE_WINDOW: Duration = Duration::from_secs(5);

/// Whether an inject emit should fire now for `pane` (recording `now`), or be
/// coalesced into the burst whose start time is already stored.
fn touch_coalesce(last: &mut HashMap<u64, Instant>, pane: u64, now: Instant) -> bool {
    match last.entry(pane) {
        std::collections::hash_map::Entry::Occupied(mut e) => {
            // saturating: a `now` behind the stored instant (clock quirks
            // under virtualization) coalesces instead of panicking.
            if now.saturating_duration_since(*e.get()) < TOUCH_COALESCE_WINDOW {
                false
            } else {
                e.insert(now);
                true
            }
        }
        std::collections::hash_map::Entry::Vacant(v) => {
            v.insert(now);
            true
        }
    }
}

/// A human submit inside one input chunk: a CR (0x0d) that is neither the
/// meta-Enter escape (ESC CR, a newline inside the composers) nor inside a
/// bracketed paste (`ESC[200~` .. `ESC[201~`). ponytail: a paste split
/// across chunks can miss or add one submit; the fold's one-to-one binding
/// bounds the effect.
pub(super) fn is_submit(bytes: &[u8]) -> bool {
    let mut in_paste = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && bytes[i..].starts_with(b"\x1b[200~") {
            in_paste = true;
            i += 6;
            continue;
        }
        if bytes[i] == 0x1b && bytes[i..].starts_with(b"\x1b[201~") {
            in_paste = false;
            i += 6;
            continue;
        }
        if bytes[i] == 0x0d && !in_paste && bytes.get(i.wrapping_sub(1)) != Some(&0x1b) {
            return true;
        }
        i += 1;
    }
    false
}

/// Length of the terminal-generated reply at the head of `b`, or 0 when `b`
/// is not one. The classes the loopback delivers as pane input through the
/// client's own terminal: DEC 1004 focus reports (the client mirrors the
/// pane's enablement to the real TTY on every view switch, so switching
/// rows answers a fresh focus-in), CPR `ESC[...R`, DA replies `ESC[?...c` /
/// `ESC[>...c`, DSR `ESC[...n`, kitty keyboard-query replies `ESC[?...u`,
/// OSC replies (BEL- or ST-terminated), and mouse encodings (SGR
/// `ESC[<b;x;yM|m`, X10 `ESC[M` + 3 coord bytes). A keyboard never emits
/// these finals with these param shapes: F1-F4 ride `ESC O P` (second byte
/// `O`, not `[`), kitty KEYBOARD events carry no `?`.
fn terminal_reply_len(b: &[u8]) -> usize {
    if b.len() < 2 || b[0] != 0x1b {
        return 0;
    }
    match b[1] {
        b'[' if b.len() >= 3 && (b[2] == b'I' || b[2] == b'O') => 3,
        b'[' => {
            // CSI: parameter bytes, then one final 0x40-0x7e.
            let mut j = 2;
            let mut saw_private = false;
            let mut saw_left = false;
            while j < b.len() && matches!(b[j], b'0'..=b'9' | b';' | b'?' | b'<' | b'=' | b'>') {
                saw_private |= matches!(b[j], b'?' | b'>');
                saw_left |= b[j] == b'<';
                j += 1;
            }
            if j >= b.len() {
                // Fragment cut at the chunk edge; the rest rides the next
                // chunk, so the tail reads as reply, not keystrokes.
                return b.len();
            }
            if !(0x40..=0x7e).contains(&b[j]) {
                return 0;
            }
            let n = j + 1;
            match b[j] {
                b'R' | b'c' | b'n' => n,
                b'u' if saw_private => n,
                b'M' | b'm' if saw_left => n,
                b'M' => n.saturating_add(3).min(b.len()),
                _ => 0,
            }
        }
        b']' => {
            // OSC reply, BEL- or ST-terminated; an unterminated body is a
            // fragment whose terminator rides the next chunk.
            let mut k = 2;
            while k < b.len() {
                if b[k] == 0x07 {
                    return k + 1;
                }
                if b[k] == 0x1b && b.get(k + 1) == Some(&b'\\') {
                    return k + 2;
                }
                k += 1;
            }
            b.len()
        }
        _ => 0,
    }
}

/// Does this input chunk carry at least one human keystroke? The client
/// forwards terminal-generated replies as pane input, so a chunk written by
/// a mere view switch carries nothing typed; those bytes never arm the
/// attended hold, never emit the touch telemetry, and never witness a
/// submit. The pane write (which already happened upstream) is untouched.
/// ponytail: a reply split across chunks can leave a fragment that reads
/// human and arms once; the fold's one-to-one binding bounds the effect,
/// same caveat `is_submit` carries for pastes.
pub(super) fn has_human_keystroke(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"\x1b[200~") {
            // A bracketed paste is human even when the pasted text itself
            // contains reply-shaped escapes.
            return true;
        }
        let skip = terminal_reply_len(&bytes[i..]);
        if skip == 0 {
            return true;
        }
        i += skip;
    }
    false
}

/// The fields of a screen verdict the draft rule reads (R1).
#[derive(serde::Deserialize)]
struct ScreenVerdict {
    #[serde(default)]
    rule_id: Option<String>,
}

/// Does `screen` show a prompt of `harness` that reads keys instead of the
/// composer: an approval, or a question menu with its free-text choice
/// (mail stays held there by the Blocked row, not by a draft row, which the
/// menu's Enter would never end)? The readiness manifest names the prompt. The selected-option marker is required too:
/// it keeps prompt words quoted in a transcript from reading as a prompt,
/// and spares every other keystroke the manifest load. Any doubt reads
/// false, so the key counts as a draft.
fn shows_permission_prompt(harness: &str, screen: &str) -> bool {
    let selected = screen.lines().any(|line| {
        line.trim_start()
            .strip_prefix(|c: char| c == '\u{276f}' || c == '\u{203a}')
            .is_some_and(|rest| rest.trim_start().starts_with(|c: char| c.is_ascii_digit()))
    });
    selected
        && footer_is_last(screen)
        && fno_agent::runtime::manifest::evaluate_screen_json(harness, screen)
            .ok()
            .and_then(|v| serde_json::from_value::<ScreenVerdict>(v).ok())
            .and_then(|v| v.rule_id)
            .is_some_and(|rule| {
                matches!(
                    rule.as_str(),
                    "permission_prompt" | "approval_prompt" | "live_blocked_form"
                )
            })
}

/// Does "esc to cancel" close the screen: within its last three lines,
/// wrapped or not, with no composer line among them? An idle agent that
/// quotes a prompt has its composer below the quote.
fn footer_is_last(screen: &str) -> bool {
    let mut tail: Vec<&str> = screen
        .lines()
        .rev()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(3)
        .collect();
    tail.reverse();
    let composer = tail.iter().any(|line| {
        line.strip_prefix(|c: char| matches!(c, '\u{276f}' | '\u{203a}' | '\u{2595}'))
            .is_some_and(|rest| !rest.trim_start().starts_with(|c: char| c.is_ascii_digit()))
    });
    let words: Vec<&str> = tail
        .iter()
        .flat_map(|line| line.split_whitespace())
        .collect();
    !composer
        && words
            .join(" ")
            .to_ascii_lowercase()
            .contains("esc to cancel")
}

/// The `operator_submit` journal row: where and when a human pressed Enter.
/// No typed text is ever recorded. Pure so tests can assert the envelope.
fn submit_row(
    mux_session: &str,
    pane: u64,
    via: &str,
    resolution: &str,
    harness_session: Option<&str>,
    harness: Option<&str>,
    fno_id: Option<&str>,
) -> serde_json::Value {
    let submit_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    serde_json::json!({
        "ts": crate::review_invocation::review_invocation_timestamp(),
        "type": "operator_submit",
        "source": "daemon",
        "data": {
            "mux_session": mux_session,
            "pane": pane,
            "via": via,
            "submit_ms": submit_ms,
            "resolution": resolution,
            "harness_session": harness_session,
            "harness": harness,
            "fno_id": fno_id,
        }
    })
}

/// The `operator_typing` journal row (C11 feed): where and when a human typed
/// without pressing Enter, so mail can wait for a live edit instead of
/// landing mid-draft. Same envelope as [`submit_row`]; `typed_ms` replaces
/// `submit_ms`. No typed text is ever recorded. Pure so tests can assert the
/// envelope.
fn typing_row(
    mux_session: &str,
    pane: u64,
    via: &str,
    resolution: &str,
    harness_session: Option<&str>,
    harness: Option<&str>,
    fno_id: Option<&str>,
) -> serde_json::Value {
    let typed_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    serde_json::json!({
        "ts": crate::review_invocation::review_invocation_timestamp(),
        "type": "operator_typing",
        "source": "daemon",
        "data": {
            "mux_session": mux_session,
            "pane": pane,
            "via": via,
            "typed_ms": typed_ms,
            "resolution": resolution,
            "harness_session": harness_session,
            "harness": harness,
            "fno_id": fno_id,
        }
    })
}

/// The fields of a witness row the arm rule reads, parsed at the boundary
/// (R1): the resolution of the pane bind and the harness session it bound.
#[derive(serde::Deserialize, Default)]
struct SubmitArmFields {
    #[serde(default)]
    data: SubmitArmData,
}

#[derive(serde::Deserialize, Default)]
struct SubmitArmData {
    #[serde(default)]
    resolution: Option<String>,
    #[serde(default)]
    harness_session: Option<String>,
}

/// The session a submit's witness row arms, or None: only a resolved bind
/// (registry row or portal row, `resolution: "ok"`) carries an address,
/// and an empty one arms nothing. Pure so the row rule is testable without
/// a server fixture.
pub(super) fn arm_session_from_row(event: &serde_json::Value) -> Option<String> {
    let fields: SubmitArmFields = serde_json::from_value(event.clone()).ok()?;
    if fields.data.resolution.as_deref() != Some("ok") {
        return None;
    }
    fields.data.harness_session.filter(|s| !s.is_empty())
}

/// Fire-and-forget conversation arm for one resolved submit: a detached
/// `fno-agent mail-hold --session <id>` (the bare door's default action is
/// the conversation arm), so the hold is live from the Enter instead of
/// from the harness prompt hook, which for a queued prompt fires minutes
/// after the witness expired (the 2026-11-19 interrupt: 72 of 81 witnessed
/// submits sat in stretches with no hold). A one-shot thread spawns and
/// waits the child, so the keystroke path never blocks and no zombie is
/// left behind. A failed spawn is silent: the hook-side arm still covers
/// the session, and no hold is worse than a late hold.
fn spawn_conversation_arm(bin: std::path::PathBuf, harness_session: String) {
    std::thread::spawn(move || {
        let mut command = std::process::Command::new(bin);
        command
            .args(["mail-hold", "--session", &harness_session])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        if let Ok(mut child) = command.spawn() {
            // Fire-and-forget: the wait only reaps the child so the server
            // holds no zombie; the exit status names nothing we act on.
            let _status = child.wait();
        }
    });
}

#[cfg(test)]
#[path = "tests/submit_arm_tests.rs"]
mod submit_arm_tests;

impl Core {
    /// Node id for a `human_touch` event on `pane`: the pane's `FNO_NODE`
    /// provenance, or a node-shaped owning-squad cwd basename. Missing
    /// provenance is preserved as a present-null event field.
    pub(super) fn pane_touch_node(&self, pane: u64) -> Option<String> {
        let cwd = self
            .session
            .find_pane(pane)
            .and_then(|(sid, _)| self.session.squad(sid))
            .map(|sq| sq.canonical_cwd().to_string());
        let node = self
            .panes
            .get(&pane)
            .and_then(|e| e.node.clone())
            .or_else(|| {
                cwd.as_deref()
                    .and_then(|c| Path::new(c).file_name())
                    .and_then(|b| b.to_str())
                    .filter(|b| super::node_id_shaped(b))
                    .map(str::to_owned)
            });
        node
    }

    /// Append one coalesced touch row to the agents journal. A failed append
    /// is counted and reported without changing input handling.
    pub(super) fn touch(&mut self, pane: u64, source: &'static str, coalesced: bool) {
        if coalesced && !touch_coalesce(&mut self.touch_last_emit, pane, Instant::now()) {
            return;
        }
        // This emergency switch controls telemetry only, never input witnesses.
        if std::env::var_os("FNO_TOUCH_EMIT").is_some_and(|v| v == "0") {
            return;
        }
        let node = self.pane_touch_node(pane);
        let resolution = if node.is_some() { "ok" } else { "failed" };
        let event = serde_json::json!({
            "ts": crate::review_invocation::review_invocation_timestamp(),
            "type": "human_touch",
            "source": "daemon",
            "data": {
                "graph_node_id": node,
                "source": source,
                "resolution": resolution,
            }
        });
        crate::pane_send_audit::queue_agents_event(
            &crate::pane_send_audit::pane_send_audit_events_path(),
            event,
            Some(&self.touch_emit_failures),
        );
    }

    /// True when a key typed into `pane` now answers a permission prompt
    /// and never reaches the composer. Read off the grid at the keystroke:
    /// the hook's blocked badge stays up until the approved tool ends, and
    /// text typed in that stretch is a real draft.
    fn permission_prompt_up(&self, pane: u64) -> bool {
        let Some(harness) = self.bound_agent(pane).and_then(|a| a.harness.as_deref()) else {
            return false;
        };
        self.panes.get(&pane).is_some_and(|entry| {
            shows_permission_prompt(harness, &crate::vt::frame_text(&entry.vt.frame()))
        })
    }

    /// Open or end the composer latch for bytes just written to `pane`. A
    /// prompt's key leaves it as it was: an earlier draft is still unsent.
    pub(super) fn note_composer_input(&mut self, pane: u64, now: Instant, bytes: &[u8]) {
        if !self.permission_prompt_up(pane) {
            self.composer.note_user_input(pane, now, is_submit(bytes));
        }
    }

    /// The registry row behind `pane`: by mux ref, then attach, else its
    /// portal row, with the `via` that found it.
    fn bound_row(&self, pane: u64) -> Option<(&'static str, &crate::agents_view::RegistryAgent)> {
        super::agent_rows_join::bind_agent_to_pane(
            &self.agents,
            &self.session_name,
            pane,
            &self.attached,
            &|a| self.worker_pane_for_agent(a),
        )
        .and_then(|i| self.agents.get(i))
        .map(|a| ("pane", a))
        .or_else(|| {
            crate::thread_viewer::row_for_pane(&self.portals, pane, &self.agents)
                .map(|a| ("portal", a))
        })
    }

    fn bound_agent(&self, pane: u64) -> Option<&crate::agents_view::RegistryAgent> {
        self.bound_row(pane).map(|(_, a)| a)
    }

    /// One `operator_submit` witness row for a human Enter on `pane`: bind
    /// the pane to its registry row (mux ref, then attach), else its portal
    /// row, and append one line to the agents journal. No row (a
    /// hand-started harness in a shell pane) writes `via: shell`,
    /// `resolution: unresolved`: the submit still counts, no transcript can
    /// join it. A failed append bumps `touch_emit_failures` and never
    /// touches the keystroke path. A resolved submit also fires the
    /// conversation arm ([`Self::spawn_conversation_arm`]) so the hold is
    /// live from the Enter.
    pub(super) fn witness_submit(&self, pane: u64) {
        let event = self.witness_row(pane, "operator_submit");
        if let Some(sid) = arm_session_from_row(&event) {
            spawn_conversation_arm(crate::digest_overlay::fno_agent_bin(), sid);
        }
        crate::pane_send_audit::queue_agents_event(
            &crate::pane_send_audit::pane_send_audit_events_path(),
            event,
            Some(&self.touch_emit_failures),
        );
    }

    /// One `operator_typing` witness row for a burst of keystrokes with no
    /// Enter on `pane` (C11 feed): the same binding and journal append as
    /// [`Self::witness_submit`], throttled to the touch burst window by the
    /// caller. The human_touch kill switch does not suppress this witness.
    /// The touch map already holds this pane's keystroke instant; the 60s
    /// auto-close guard reads it from there.
    pub(super) fn witness_typing(&self, pane: u64) {
        let event = self.witness_row(pane, "operator_typing");
        crate::pane_send_audit::queue_agents_event(
            &crate::pane_send_audit::pane_send_audit_events_path(),
            event,
            Some(&self.touch_emit_failures),
        );
    }

    /// True when `pane` received operator keystrokes within the last 60
    /// seconds: the auto-close guard's question. The touch map is the
    /// signal (one entry per keystroke burst, purged with the pane), so no
    /// record answers false and a pane the operator never typed into
    /// retires exactly as before.
    pub(super) fn typed_recently(&self, pane: u64) -> bool {
        self.touch_last_emit
            .get(&pane)
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(60))
    }

    /// The witness envelope for `pane` (`operator_submit` or
    /// `operator_typing`): bind the pane to its registry row (mux ref, then
    /// attach), else its portal row.
    fn witness_row(&self, pane: u64, kind: &str) -> serde_json::Value {
        let (via, resolution, agent) = match self.bound_row(pane) {
            Some((via, a)) => (via, "ok", Some(a)),
            None => ("shell", "unresolved", None),
        };
        let (harness_session, harness, fno_id) = match agent {
            Some(a) => (
                a.harness_session_id
                    .clone()
                    .or_else(|| a.effective_identity().map(str::to_string)),
                a.harness.clone(),
                a.session_id.clone(),
            ),
            None => (None, None, None),
        };
        match kind {
            "operator_submit" => submit_row(
                &self.session_name,
                pane,
                via,
                resolution,
                harness_session.as_deref(),
                harness.as_deref(),
                fno_id.as_deref(),
            ),
            _ => typing_row(
                &self.session_name,
                pane,
                via,
                resolution,
                harness_session.as_deref(),
                harness.as_deref(),
                fno_id.as_deref(),
            ),
        }
    }

    /// The tail of the `CoreMsg::Input` arm, one call from `handle_msg` so
    /// server.rs only shrinks: touch telemetry, the typing witness and the
    /// submit witness. A keystroke only witnesses a human Enter (or a live
    /// draft, `operator_typing`), and a resolved submit also arms the
    /// conversation hold through the bare `mail-hold` door
    /// ([`Self::spawn_conversation_arm`]): the harness prompt hook stays the
    /// re-arm path, but it fires late for a prompt the harness queued
    /// mid-answer, so Enter-time arming is what keeps a live chat covered.
    /// A keystroke here is past the relay guard - PaneSend and relay writes
    /// never reach this - and past the reply classifier: terminal-generated
    /// loopback (focus reports, query replies, mouse encodings) is not
    /// steering, so a viewed row witnesses nothing.
    pub(super) fn input_tail(&mut self, focus: u64, bytes: &[u8]) {
        self.input_tail_at(focus, bytes, Instant::now());
    }

    /// `input_tail` with the burst clock supplied: the window verdict is one
    /// comparison on the caller's instant, so the tests drive it instead of
    /// sleeping out a real coalesce window on a loaded machine.
    pub(super) fn input_tail_at(&mut self, focus: u64, bytes: &[u8], now: Instant) {
        if !has_human_keystroke(bytes) {
            return;
        }
        // A prompt takes the key, so it is neither a draft nor a submit: a
        // submit row here would end a draft typed before the prompt. The
        // burst is backdated so the next composer key opens its own.
        if self.permission_prompt_up(focus) {
            self.touch(focus, "inject", true);
            if let Some(ended) = now.checked_sub(TOUCH_COALESCE_WINDOW) {
                self.touch_last_emit.insert(focus, ended);
            }
            return;
        }
        // One verdict per burst drives touch, typing witness and the burst
        // window: a submit writes `operator_submit` only (the Enter IS the
        // end of the draft); a non-submit burst writes one `operator_typing`
        // row per [`TOUCH_COALESCE_WINDOW`].
        let submit = is_submit(bytes);
        let burst = touch_coalesce(&mut self.touch_last_emit, focus, now);
        if burst {
            self.touch(focus, "inject", false);
            if !submit {
                self.witness_typing(focus);
            }
        }
        if submit {
            self.witness_submit(focus);
        }
    }

    /// The desktop app's live draft on `pane` (a [`ClientMsg::DraftHint`]):
    /// the same latch a keystroke opens, and the same coalesced C11
    /// witness, with no bytes to write. The app's composer holds the text
    /// locally until its send, so this hint is the only proof the pane's
    /// session has unsent operator words pending; the submit clears the
    /// latch the send's own Enter opens. The burst map is shared with real
    /// typing on purpose: a hint inside a live keystroke burst adds no
    /// second witness row.
    pub(super) fn draft_hint(&mut self, id: u64, pane: u64) {
        self.draft_hint_at(id, pane, Instant::now());
    }

    /// `draft_hint` with the clock supplied: the hold verdict is one
    /// comparison on the caller's instant, so the tests drive it instead
    /// of sleeping out a real hold window on a loaded machine.
    pub(super) fn draft_hint_at(&mut self, id: u64, pane: u64, now: Instant) {
        // A hint arms only a pane its sender actually views: the same rule
        // the app's PaneInput write passes, so a stray or hostile pane id
        // cannot hold mail off a pane nobody is drafting into.
        if !self.pane_visible_to(id, pane) {
            return;
        }
        self.composer.note_user_input(pane, now, false);
        if touch_coalesce(&mut self.touch_last_emit, pane, now) {
            self.witness_typing(pane);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pane_touch_node_cwd_fallback_and_none() {
        use crate::tree::{Node, Tab};
        let mut core = super::super::tests::empty_core();
        // No PaneEntry exists for either pane (no FNO_NODE provenance), so
        // the squad-cwd-basename fallback decides the node id.
        core.session.add_squad(
            1,
            vec!["/tmp/worktrees/x-cccc".into()],
            None,
            Tab {
                name: None,
                id: 1,
                root: Node::Leaf(7),
                focus: 7,
            },
        );
        core.session.add_squad(
            2,
            vec!["/tmp/worktrees/footnote".into()],
            None,
            Tab {
                name: None,
                id: 2,
                root: Node::Leaf(8),
                focus: 8,
            },
        );
        assert_eq!(core.pane_touch_node(7).as_deref(), Some("x-cccc"));
        // Unshaped basename: no node; the event carries a present null and failed resolution.
        assert!(core.pane_touch_node(8).is_none());
        assert!(core.pane_touch_node(99).is_none());
    }

    #[test]
    fn is_submit_reads_a_bare_cr_and_rejects_paste_and_meta_enter() {
        assert!(is_submit(b"ship it\r"), "a typed Enter is a submit");
        assert!(is_submit(b"ship it\r\n"), "CRLF still carries one CR");
        // A CR inside a bracketed paste is pasted text, not a submit.
        assert!(!is_submit(b"\x1b[200~a\rb\x1b[201~"));
        // ESC CR is meta-Enter, a newline in the composers.
        assert!(!is_submit(b"\x1b\r"));
        assert!(!is_submit(b"no enter here"));
        assert!(!is_submit(b""));
    }

    #[test]
    fn submit_row_carries_the_envelope_and_no_text() {
        let row = submit_row(
            "main",
            7,
            "portal",
            "ok",
            Some("ccccdddd-1111-2222-3333-444455556666"),
            Some("claude"),
            Some("t-cccc-worker"),
        );
        assert_eq!(row["type"], "operator_submit");
        assert_eq!(row["source"], "daemon");
        let data = &row["data"];
        assert_eq!(data["mux_session"], "main");
        assert_eq!(data["pane"], 7);
        assert_eq!(data["via"], "portal");
        assert_eq!(data["resolution"], "ok");
        assert_eq!(
            data["harness_session"],
            "ccccdddd-1111-2222-3333-444455556666"
        );
        assert_eq!(data["harness"], "claude");
        assert_eq!(data["fno_id"], "t-cccc-worker");
        assert!(
            data["submit_ms"].as_u64().is_some(),
            "submit_ms is the millisecond join key"
        );
        assert!(
            row.to_string().len() < 400,
            "the row names where and when, never what was typed"
        );
    }

    fn witness_test_core(pane: u64) -> super::super::Core {
        use crate::agents_view::RegistryAgent;
        use crate::tree::{Node, Tab};
        let mut core = super::super::tests::empty_core();
        core.session.add_squad(
            1,
            vec!["/fixture".into()],
            None,
            Tab {
                name: None,
                id: 1,
                root: Node::Leaf(pane),
                focus: pane,
            },
        );
        core.agents = vec![RegistryAgent {
            name: "worker".into(),
            cwd: "/fixture".into(),
            mux: Some(("test".into(), pane)),
            harness: Some("claude".into()),
            session_id: Some("t-cccc-worker".into()),
            harness_session_id: Some("ccccdddd-1111-2222-3333-444455556666".into()),
            ..Default::default()
        }];
        core
    }

    /// The client each hint test attaches: it views the squad tab that
    /// holds `witness_test_core`'s leaf, so its DraftHint passes the
    /// visibility gate and arms the pane.
    fn hint_client() -> crate::server::Client {
        crate::server::Client {
            id: 1,
            reliable_tx: tokio::sync::mpsc::channel(1).0,
            dirty: Default::default(),
            notify: Arc::new(tokio::sync::Notify::new()),
            synced_modes: Default::default(),
            view: (1, 1),
            visible: Default::default(),
            dims: (24, 80),
            passive: false,
            last_press: None,
        }
    }

    /// The hint tests witness rows, so each takes the journal env under
    /// the shared guard and gets a fresh temp dir. Returns `(guard, dir)`;
    /// the caller drops the guard and removes the dir at the end.
    fn hint_journal_env(tag: &str) -> (std::sync::MutexGuard<'static, ()>, std::path::PathBuf) {
        let guard = crate::pane_send_audit::FNO_AGENT_HOME_GUARD
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "fno-hint-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("FNO_AGENT_HOME", &dir);
        (guard, dir)
    }

    fn journal_submits(dir: &Path) -> Vec<serde_json::Value> {
        journal_rows(dir, "operator_submit")
    }

    #[test]
    fn a_human_enter_in_a_bound_pane_writes_one_operator_submit_row() {
        use crate::server::CoreMsg;
        let guard = crate::pane_send_audit::FNO_AGENT_HOME_GUARD
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "fno-witness-bound-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("FNO_AGENT_HOME", &dir);

        let mut core = witness_test_core(7);
        core.clients.push(crate::server::Client {
            id: 1,
            reliable_tx: tokio::sync::mpsc::channel(1).0,
            dirty: Default::default(),
            notify: Arc::new(tokio::sync::Notify::new()),
            synced_modes: Default::default(),
            view: (1, 1),
            visible: Default::default(),
            dims: (24, 80),
            passive: false,
            last_press: None,
        });
        core.handle(CoreMsg::Input {
            id: 1,
            bytes: b"ship it\r".to_vec(),
        });
        let rows = journal_submits(&dir);
        assert_eq!(rows.len(), 1, "exactly one witness row for one Enter");
        let data = &rows[0]["data"];
        assert_eq!(data["pane"], 7);
        assert_eq!(data["via"], "pane");
        assert_eq!(data["resolution"], "ok");
        assert_eq!(
            data["harness_session"],
            "ccccdddd-1111-2222-3333-444455556666"
        );
        assert_eq!(data["harness"], "claude");
        assert_eq!(data["fno_id"], "t-cccc-worker");

        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_relay_claim_bounce_writes_no_witness_row() {
        use crate::server::CoreMsg;
        let guard = crate::pane_send_audit::FNO_AGENT_HOME_GUARD
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "fno-witness-bounce-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("FNO_AGENT_HOME", &dir);

        let mut core = witness_test_core(7);
        core.clients.push(crate::server::Client {
            id: 1,
            reliable_tx: tokio::sync::mpsc::channel(1).0,
            dirty: Default::default(),
            notify: Arc::new(tokio::sync::Notify::new()),
            synced_modes: Default::default(),
            view: (1, 1),
            visible: Default::default(),
            dims: (24, 80),
            passive: false,
            last_press: None,
        });
        // A live relay holder on the focused pane bounces the keystroke
        // before the touch/witness arm ever runs.
        core.claims.insert(7, std::process::id());
        core.handle(CoreMsg::Input {
            id: 1,
            bytes: b"ship it\r".to_vec(),
        });
        assert!(
            journal_submits(&dir).is_empty(),
            "a bounced keystroke witnesses nothing"
        );

        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unbound_pane_writes_an_unresolved_shell_row() {
        use crate::server::CoreMsg;
        let guard = crate::pane_send_audit::FNO_AGENT_HOME_GUARD
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "fno-witness-shell-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("FNO_AGENT_HOME", &dir);

        // Pane 9: a squad tab focuses it, but no registry row and no portal
        // bind it - a hand-started harness in a shell pane.
        let mut core = witness_test_core(7);
        core.agents.clear();
        core.session.add_squad(
            2,
            vec!["/fixture".into()],
            None,
            crate::tree::Tab {
                name: None,
                id: 2,
                root: crate::tree::Node::Leaf(9),
                focus: 9,
            },
        );
        core.clients.push(crate::server::Client {
            id: 1,
            reliable_tx: tokio::sync::mpsc::channel(1).0,
            dirty: Default::default(),
            notify: Arc::new(tokio::sync::Notify::new()),
            synced_modes: Default::default(),
            view: (2, 2),
            visible: Default::default(),
            dims: (24, 80),
            passive: false,
            last_press: None,
        });
        core.handle(CoreMsg::Input {
            id: 1,
            bytes: b"hello\r".to_vec(),
        });
        let rows = journal_submits(&dir);
        assert_eq!(rows.len(), 1);
        let data = &rows[0]["data"];
        assert_eq!(data["via"], "shell");
        assert_eq!(data["resolution"], "unresolved");
        assert!(data["harness_session"].is_null());
        assert!(data["harness"].is_null());
        assert!(data["fno_id"].is_null());

        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// A pinned-journal env for the typing-witness tests: the
    /// `FNO_AGENT_HOME_GUARD` plus a fresh temp agents home.
    fn witness_env(tag: &str) -> (std::sync::MutexGuard<'static, ()>, std::path::PathBuf) {
        let guard = crate::pane_send_audit::FNO_AGENT_HOME_GUARD
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "fno-typing-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("FNO_AGENT_HOME", &dir);
        (guard, dir)
    }

    fn journal_rows(dir: &Path, event_type: &str) -> Vec<serde_json::Value> {
        // The one journal writer fsyncs every commit and the suite runs
        // tests in parallel, so on a loaded machine the commit can lag the
        // queue past any fixed bound. A false ack means "not done yet",
        // never a broken contract: every row this test queued sits ahead of
        // the flush in the FIFO, so the first proved flush commits them
        // all. The callers' row asserts judge the content.
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let proved = crate::pane_send_audit::flush_agents_journal(Duration::from_secs(5));
            let rows = journal_rows_query(dir, event_type);
            if proved || Instant::now() >= deadline {
                return rows;
            }
        }
    }

    fn journal_rows_query(dir: &Path, event_type: &str) -> Vec<serde_json::Value> {
        crate::event_store::query_events(
            &dir.join("events.jsonl"),
            &crate::event_store::EventQuery::of_types(&[event_type]),
        )
        .unwrap_or_default()
        .iter()
        .filter_map(|row| serde_json::from_str(&row.line).ok())
        .collect()
    }

    fn typing_client_core() -> super::super::Core {
        let mut core = witness_test_core(7);
        core.clients.push(crate::server::Client {
            id: 1,
            reliable_tx: tokio::sync::mpsc::channel(1).0,
            dirty: Default::default(),
            notify: Arc::new(tokio::sync::Notify::new()),
            synced_modes: Default::default(),
            view: (1, 1),
            visible: Default::default(),
            dims: (24, 80),
            passive: false,
            last_press: None,
        });
        core
    }

    #[test]
    fn a_typing_burst_without_enter_writes_one_operator_typing_row() {
        use crate::server::CoreMsg;
        let (guard, dir) = witness_env("burst");
        let mut core = typing_client_core();
        core.handle(CoreMsg::Input {
            id: 1,
            bytes: b"abc".to_vec(),
        });
        let rows = journal_rows(&dir, "operator_typing");
        assert_eq!(rows.len(), 1, "one non-submit burst, one typing row");
        let data = &rows[0]["data"];
        assert_eq!(data["pane"], 7);
        assert_eq!(data["via"], "pane");
        assert_eq!(data["resolution"], "ok");
        assert_eq!(
            data["harness_session"],
            "ccccdddd-1111-2222-3333-444455556666"
        );
        assert!(
            data["typed_ms"].as_u64().is_some(),
            "typed_ms is the millisecond join key"
        );
        assert!(
            journal_rows(&dir, "operator_submit").is_empty(),
            "no Enter, no submit row"
        );
        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn failed_human_touch_append_is_counted_without_panicking() {
        use crate::server::CoreMsg;
        let (guard, dir) = witness_env("human-touch-failure");
        let blocked_home = dir.join("file");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&blocked_home, b"not a directory").unwrap();
        std::env::set_var("FNO_AGENT_HOME", &blocked_home);
        let mut core = typing_client_core();
        core.handle(CoreMsg::Input {
            id: 1,
            bytes: b"ship it\r".to_vec(),
        });
        assert!(crate::pane_send_audit::flush_agents_journal(
            Duration::from_secs(10)
        ));

        assert_eq!(
            core.touch_emit_failures.load(Ordering::Relaxed),
            2,
            "both human_touch and operator_submit append failures are counted"
        );

        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_bursts_within_the_window_write_one_typing_row() {
        let (guard, dir) = witness_env("coalesce");
        let mut core = typing_client_core();
        let t0 = Instant::now();
        core.input_tail_at(7, b"a", t0);
        core.input_tail_at(7, b"b", t0 + Duration::from_secs(1));
        assert_eq!(
            journal_rows(&dir, "operator_typing").len(),
            1,
            "bursts inside the coalesce window ride one row"
        );
        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_burst_after_the_window_writes_a_second_typing_row() {
        let (guard, dir) = witness_env("window");
        let mut core = typing_client_core();
        let t0 = Instant::now();
        core.input_tail_at(7, b"a", t0);
        // The row stamps typed_ms at wall-clock millisecond resolution and
        // the store reads a byte-identical line as an idempotent retry, so
        // two bursts inside one real millisecond collapse into one row. Let
        // the wall clock move; the burst clock stays synthetic.
        std::thread::sleep(Duration::from_millis(2));
        core.input_tail_at(
            7,
            b"b",
            t0 + super::TOUCH_COALESCE_WINDOW + Duration::from_secs(1),
        );
        assert_eq!(
            journal_rows(&dir, "operator_typing").len(),
            2,
            "a burst past the window opens a new one"
        );
        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_key_on_a_permission_prompt_writes_no_witness_row() {
        let (guard, dir) = witness_env("prompt");
        let mut core = typing_client_core();
        core.shells = vec!["/bin/cat".into()];
        core.next_pane_id = 7;
        let pane = core.spawn_pane(24, 80, "/fixture").unwrap();
        let t0 = Instant::now();
        let show = |core: &mut super::super::Core, screen: &str| {
            let entry = core.panes.get_mut(&pane).unwrap();
            entry.vt.feed(b"\x1b[2J\x1b[H");
            entry.vt.feed(screen.as_bytes());
        };
        show(
            &mut core,
            "Do you want to proceed?\r\n \u{276f} 1. Yes\r\n   2. No\r\nesc to cancel\r\n",
        );
        core.input_tail_at(pane, b"1", t0);
        core.input_tail_at(pane, b"\r", t0);
        assert!(journal_rows(&dir, "operator_typing").is_empty());
        assert!(journal_rows(&dir, "operator_submit").is_empty());
        // The words with no prompt on screen: unknown still counts, and the
        // key right after the answer is inside the old burst window.
        show(&mut core, "Do you want to proceed?\r\n\u{276f} \r\n");
        core.input_tail_at(pane, b"x", t0 + Duration::from_secs(1));
        assert_eq!(journal_rows(&dir, "operator_typing").len(), 1);
        // A question menu takes the pick and the free-text keys alike.
        show(
            &mut core,
            "Which database?\r\n  1. Postgres\r\n\u{276f} 3. Type something else\r\n\
             enter to submit \u{b7} esc to cancel\r\n",
        );
        for key in [&b"1"[..], b"h", b"\r"] {
            core.input_tail_at(pane, key, t0 + Duration::from_secs(10));
        }
        show(
            &mut core,
            "Exit plan mode?\r\n\r\nClaude wants to exit plan mode\r\n\r\n\
             \u{276f} 1. Yes, and switch to default\r\n  2. No\r\n\r\n\
             enter to confirm \u{b7} esc to cancel\r\n",
        );
        core.input_tail_at(pane, b"1", t0 + Duration::from_secs(20));
        // A half-width pane wraps the plan footer.
        show(
            &mut core,
            "Would you like to proceed?\r\n\u{276f} 1. Yes\r\n  2. No\r\n\
             ctrl+g to edit in Vim \u{b7} esc to\r\n   cancel\r\n\u{2500}\u{2500}\u{2500}\r\n",
        );
        core.input_tail_at(pane, b"1", t0 + Duration::from_secs(20));
        assert_eq!(journal_rows(&dir, "operator_typing").len(), 1);
        // An idle Codex quoting its own prompt: the words are a draft.
        core.agents[0].harness = Some("codex".into());
        std::thread::sleep(Duration::from_millis(2));
        show(
            &mut core,
            "Would you like to run the following command?\r\n\u{203a} 1. Yes, proceed (y)\r\n\
             Press enter to confirm or esc to cancel\r\n\u{203a} half a thought\r\n  100% left\r\n",
        );
        core.input_tail_at(pane, b"x", t0 + Duration::from_secs(30));
        assert_eq!(journal_rows(&dir, "operator_typing").len(), 2);
        assert_eq!(journal_rows(&dir, "operator_typing").len(), 1);
        assert!(journal_rows(&dir, "operator_submit").is_empty());
        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_submit_writes_operator_submit_and_no_typing_row() {
        use crate::server::CoreMsg;
        let (guard, dir) = witness_env("submit");
        let mut core = typing_client_core();
        core.handle(CoreMsg::Input {
            id: 1,
            bytes: b"abc\r".to_vec(),
        });
        assert_eq!(journal_rows(&dir, "operator_submit").len(), 1);
        assert!(
            journal_rows(&dir, "operator_typing").is_empty(),
            "the Enter ends the draft: submit rows only"
        );
        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn terminal_replies_never_eat_human_keystrokes() {
        // The classifier's false-positive class: sequences a keyboard
        // legitimately produces that sit next to the reply shapes.
        assert!(super::has_human_keystroke(b"a"));
        assert!(super::has_human_keystroke(b"\x1b[A"), "up arrow");
        assert!(super::has_human_keystroke(b"\x1b[3~"), "delete");
        assert!(
            super::has_human_keystroke(b"\x1bOR"),
            "F3 rides ESC O, not ESC ["
        );
        assert!(
            super::has_human_keystroke(b"\x1b[97;5u"),
            "kitty keyboard input has no ?"
        );
        assert!(super::has_human_keystroke(b"\x1b"), "a lone Esc");
        assert!(
            super::has_human_keystroke(b"\x1b[200~line one\r\n\x1b[6n\x1b[201~"),
            "a paste is human even when its text contains reply shapes"
        );
        // The pure reply classes, whole-chunk and mixed with real keys.
        assert!(!super::has_human_keystroke(b"\x1b[I"));
        assert!(
            !super::has_human_keystroke(b"\x1b[M#*%"),
            "an X10 mouse encoding carries three coord bytes"
        );
        assert!(!super::has_human_keystroke(b"\x1b[12;34R\x1b[I"));
        assert!(
            super::has_human_keystroke(b"\x1b[Ia"),
            "a mixed chunk still carries the typed a"
        );
    }

    #[test]
    fn a_portal_seated_panes_enter_writes_the_thread_witness_row() {
        use crate::server::CoreMsg;
        use crate::thread_viewer::Portal;
        let guard = crate::pane_send_audit::FNO_AGENT_HOME_GUARD
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "fno-witness-portal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("FNO_AGENT_HOME", &dir);
        let mut core = witness_test_core(7);
        core.agents = vec![crate::agents_view::RegistryAgent {
            name: "thread".into(),
            cwd: "/fixture".into(),
            mux: None,
            harness: Some("codex".into()),
            session_id: Some("thread-id".into()),
            harness_session_id: Some("dddddddd-1112-2222-3333-444455556666".into()),
            ..Default::default()
        }];
        core.portals.insert(
            0,
            Portal {
                row_key: "thread-id".into(),
                seat: 7,
                tab: 5,
            },
        );
        core.clients.push(crate::server::Client {
            id: 1,
            reliable_tx: tokio::sync::mpsc::channel(1).0,
            dirty: Default::default(),
            notify: Arc::new(tokio::sync::Notify::new()),
            synced_modes: Default::default(),
            view: (1, 1),
            visible: Default::default(),
            dims: (24, 80),
            passive: false,
            last_press: None,
        });
        core.handle(CoreMsg::Input {
            id: 1,
            bytes: b"hello\r".to_vec(),
        });
        let rows = journal_submits(&dir);
        assert_eq!(rows.len(), 1, "one Enter, one witness row");
        let data = &rows[0]["data"];
        assert_eq!(data["via"], "portal");
        assert_eq!(data["resolution"], "ok");
        assert_eq!(
            data["harness_session"], "dddddddd-1112-2222-3333-444455556666",
            "the thread's harness_session joins the portal seat"
        );

        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The app-chat replay: a draft hint arms the pane, a live
    /// mail send refuses at the guard (queues durable, types nothing), and
    /// the app's own Enter - riding PaneInput, whose Ok arm clears the
    /// latch - releases it.
    #[test]
    fn a_draft_hint_holds_mail_until_the_app_enter_releases_it() {
        // The hint witnesses like a keystroke burst, so the journal write
        // needs the same env isolation even though the test asserts no row.
        let (guard, dir) = hint_journal_env("hold");
        let mut core = witness_test_core(7);
        core.clients.push(hint_client());
        let t0 = Instant::now();
        core.draft_hint_at(1, 7, t0);
        assert!(
            core.composer.user_hold(7, t0 + Duration::from_secs(14)),
            "the draft hint arms the pane's USER hold"
        );
        let refused = core.pane_send_gated(7, b"queued mail\r", true, None, Ok(Vec::new()), true);
        assert!(
            matches!(
                refused,
                crate::proto::ServerMsg::Err {
                    code: crate::proto::err_code::TARGET_NOT_IDLE,
                    ..
                }
            ),
            "a live send into the draft queues durable instead of typing: {refused:?}"
        );
        // pane_input's Ok arm on the app's paste+Enter chunk.
        let enter_at = t0 + Duration::from_millis(500);
        core.composer.note_user_input(7, enter_at, true);
        assert!(
            !core.composer.user_hold(7, enter_at),
            "the app's own Enter ends the draft"
        );
        let after = core.pane_send_gated(7, b"queued mail\r", true, None, Ok(Vec::new()), true);
        assert!(
            !matches!(
                after,
                crate::proto::ServerMsg::Err {
                    code: crate::proto::err_code::TARGET_NOT_IDLE,
                    ..
                }
            ),
            "the released pane no longer refuses at the guard: {after:?}"
        );

        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_draft_hint_arms_only_a_pane_its_client_views() {
        let (guard, dir) = hint_journal_env("visibility");
        let mut core = witness_test_core(7);
        core.clients.push(hint_client());
        let t0 = Instant::now();
        core.draft_hint_at(1, 7, t0);
        assert!(
            core.composer.user_hold(7, t0),
            "a pane the client views arms on its hint"
        );
        core.draft_hint_at(1, 99, t0);
        assert!(
            !core.composer.user_hold(99, t0),
            "a pane outside the client's view does not arm"
        );
        core.draft_hint_at(42, 8, t0);
        assert!(
            !core.composer.user_hold(8, t0),
            "an unknown client arms nothing"
        );

        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The hint's C11 witness rides the same 5s burst map as keystrokes:
    /// one `operator_typing` row per window, never one per keystroke.
    #[test]
    fn a_draft_hint_writes_one_coalesced_typing_row_per_window() {
        let (guard, dir) = hint_journal_env("witness");
        let mut core = witness_test_core(7);
        core.clients.push(hint_client());
        let t0 = Instant::now();
        core.draft_hint_at(1, 7, t0);
        core.draft_hint_at(1, 7, t0 + Duration::from_secs(1));
        let rows = journal_rows(&dir, "operator_typing");
        assert_eq!(
            rows.len(),
            1,
            "hints inside one burst window coalesce to one row"
        );
        core.draft_hint_at(1, 7, t0 + Duration::from_secs(6));
        assert_eq!(
            journal_rows(&dir, "operator_typing").len(),
            2,
            "a hint in a fresh window re-witnesses"
        );

        std::env::remove_var("FNO_AGENT_HOME");
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
