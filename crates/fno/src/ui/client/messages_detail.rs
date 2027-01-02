//! The session details modal behind a Messages row's `d` (the design's
//! info button): everything the projection, the roster and the
//! `mail-threads details` action hold about one session, on the provenance
//! Popup. A field no source holds prints nothing - the provenance card's
//! rule - and the label-and-value row builder is feed_detail's, shared, so
//! the two modals cannot drift.

use super::*;
use crate::popup::{Anchor, Popup, PopupRow};
use crate::proto::AgentRow;
use serde_json::Value;

/// The open modal: its popup carries the rows; keys fold in the caller.
/// `values[i]` is the copyable value of popup target `i`: every field row is
/// an Entry target and pushes exactly one value, so the alignment holds by
/// construction. `key` is the participant the modal opened on: a token
/// answer names its key, and only a modal still open on that row paints it.
/// `tokens_pending` clears when an answer (or a miss) lands, so a duplicate
/// is never painted twice.
pub(crate) struct SessionDetail {
    pub(crate) popup: Popup,
    pub(crate) values: Vec<String>,
    pub(crate) key: String,
    pub(crate) tokens_pending: bool,
}

/// What one key on the modal asks of the caller.
#[derive(Debug, PartialEq)]
pub(crate) enum DetailKey {
    /// Esc or q: close the modal.
    Close,
    /// y: deliver the selected field's value to the clipboard.
    Copy(String),
    /// Anything else, including an arrow that moved the selection.
    Stay,
}

impl SessionDetail {
    /// A modal over field rows built by [`super::feed_detail::field_entry`].
    pub(crate) fn new(title: &str, rows: Vec<PopupRow>, values: Vec<String>, key: String) -> Self {
        let popup = Popup::new(rows, Anchor::Center)
            .title(title)
            .footer(footer(&values))
            .plain_body();
        Self {
            popup,
            values,
            key,
            tokens_pending: false,
        }
    }

    /// One folded key: Up and Down walk the field rows, y copies the
    /// selected value, Esc or q closes.
    pub(super) fn on_key(&mut self, key: ModalKey, term: (u16, u16)) -> DetailKey {
        let dir = match key {
            ModalKey::Esc | ModalKey::Byte(b'q') => return DetailKey::Close,
            ModalKey::Byte(b'y') => {
                return self
                    .values
                    .get(self.popup.sel)
                    .cloned()
                    .map_or(DetailKey::Stay, DetailKey::Copy);
            }
            ModalKey::Up | ModalKey::Byte(b'k') => crate::popup::NavDir::Up,
            ModalKey::Down | ModalKey::Byte(b'j') => crate::popup::NavDir::Down,
            _ => return DetailKey::Stay,
        };
        self.popup.nav(dir);
        self.popup.follow_sel(term);
        DetailKey::Stay
    }
}

/// The footer names `y` only when a field row exists to copy.
fn footer(values: &[String]) -> &'static str {
    if values.is_empty() {
        "esc close"
    } else {
        "y copy · esc close"
    }
}

/// One bound over the `mail-threads details` subprocess: the modal opens
/// without tokens, and they arrive (or miss) inside this budget, never
/// later. The old path ran this subprocess inline on the UI thread with an
/// unbounded wait - a loaded machine froze the client on the `d` press.
const DETAILS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Open the modal on one participant key: projection row first, the
/// roster beside it, tokens and cost fetched OFF the UI loop - the modal
/// opens now, and [`apply_tokens`] paints the token rows when the bounded
/// subprocess answers.
pub(crate) fn open(view: &mut View, key: String) {
    let proj_row = view
        .messages_board
        .as_ref()
        .and_then(|b| b.snapshot.projection.as_ref())
        .and_then(|p| p.get("participants"))
        .and_then(Value::as_array)
        .and_then(|ps| {
            ps.iter()
                .find(|p| p.get("key").and_then(Value::as_str) == Some(key.as_str()))
        })
        .cloned();
    let roster = view
        .layout
        .agents
        .iter()
        .find(|a| a.harness_session_id.as_deref() == Some(key.as_str()) || a.name == key)
        .cloned();
    let sid = roster
        .as_ref()
        .and_then(|a| a.harness_session_id.clone())
        .unwrap_or_else(|| key.clone());
    let (rows, values) = rows(&key, proj_row.as_ref(), roster.as_ref());
    let mut detail = SessionDetail::new("session details", rows, values, key.clone());
    detail.tokens_pending = view.details_tx.is_some();
    if let Some(b) = view.messages_board.as_mut() {
        b.detail = Some(detail);
    }
    if let Some(tx) = &view.details_tx {
        let tx = tx.clone();
        tokio::spawn(async move {
            let tokens = fetch_tokens(sid).await;
            let _ = tx.send((key, tokens));
        });
    }
}

/// The modal's field rows and their copyable values, from the projection
/// row and the roster row. Free of `View` so the tests build it from plain
/// rows.
fn rows(
    key: &str,
    proj_row: Option<&Value>,
    roster: Option<&AgentRow>,
) -> (Vec<PopupRow>, Vec<String>) {
    let mut rows = vec![PopupRow::Header(format!("session {key}")), PopupRow::Rule];
    let mut values = Vec::new();
    let mut field = |label: &str, value: Option<String>| {
        super::feed_detail::field_entry(label, value, &mut rows, &mut values);
    };
    if let Some(p) = proj_row {
        let g = |k: &str| -> Option<String> {
            p.get(k)
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        field("fno id", g("fno_id"));
        field("session id", g("session_id"));
        field(
            "short id",
            g("session_id").and_then(|id| id.get(..8).map(str::to_string)),
        );
        field("harness", g("harness"));
        field("effort", g("effort"));
        field("node", g("node"));
        field("created", g("created_at"));
        field("ended", g("exited_at"));
    }
    if let Some(a) = roster {
        field("model", a.model.clone());
        field("pr", a.pr.map(|n| n.to_string()));
    }
    (rows, values)
}

/// The `mail-threads details` action over one session id, bounded and off
/// the UI thread: tokens and cost, or None when the binary, the registry
/// row, the transcript or the budget is gone (a modal never blocks on a
/// failed read, and now it never blocks at all).
async fn fetch_tokens(sid: String) -> Option<Value> {
    let out = tokio::time::timeout(
        DETAILS_TIMEOUT,
        tokio::process::Command::new(crate::digest_overlay::fno_agent_bin())
            .args(["mail-threads", "details", "--session", &sid])
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

/// Paint one token answer onto the open modal: the token field rows,
/// appended after the provenance rows, each a target with its value.
pub(crate) fn apply_tokens(detail: &mut SessionDetail, tokens: &Value) {
    let get = |k: &str| {
        tokens
            .get("tokens")
            .and_then(|v| v.get(k))
            .and_then(Value::as_u64)
            .map(|n| n.to_string())
    };
    let cost = tokens
        .get("cost_usd")
        .and_then(Value::as_f64)
        .map(|c| format!("${c:.4}"));
    for (label, value) in [
        ("fresh input", get("input")),
        ("output", get("output")),
        ("cache read", get("cache_read")),
        ("cache write", get("cache_write")),
        ("api cost", cost),
    ] {
        super::feed_detail::field_entry(label, value, &mut detail.popup.rows, &mut detail.values);
    }
    detail.popup.chrome.footer = Some(footer(&detail.values).to_string());
}

#[cfg(test)]
mod detail_tests {
    use super::*;

    /// Every field the sources hold is a target with its value at the same
    /// index, tokens included; a field no source holds prints nothing. The
    /// arrows walk the targets, y copies the selected value, Esc closes.
    #[test]
    fn every_field_is_a_target_and_y_copies_the_selected_value() {
        let proj = serde_json::json!({
            "fno_id": "fno-1",
            "session_id": "abcdef0123456789",
            "harness": "claude",
            "node": ""
        });
        let (rows, values) = rows("k", Some(&proj), None);
        let mut d = SessionDetail::new("session details", rows, values, "k".into());
        assert_eq!(
            d.values,
            ["fno-1", "abcdef0123456789", "abcdef01", "claude"]
        );
        assert_eq!(d.popup.targets().len(), d.values.len());
        assert_eq!(d.popup.chrome.footer.as_deref(), Some("y copy · esc close"));
        let term = (40, 120);
        assert_eq!(
            d.on_key(ModalKey::Byte(b'y'), term),
            DetailKey::Copy("fno-1".into())
        );
        assert_eq!(d.on_key(ModalKey::Down, term), DetailKey::Stay);
        assert_eq!(
            d.on_key(ModalKey::Byte(b'y'), term),
            DetailKey::Copy("abcdef0123456789".into())
        );
        let tokens = serde_json::json!({"tokens": {"input": 10}, "cost_usd": 0.5});
        apply_tokens(&mut d, &tokens);
        assert_eq!(
            d.values,
            [
                "fno-1",
                "abcdef0123456789",
                "abcdef01",
                "claude",
                "10",
                "$0.5000"
            ]
        );
        assert_eq!(d.popup.targets().len(), d.values.len());
        for _ in 0..d.values.len() {
            d.on_key(ModalKey::Down, term);
        }
        assert_eq!(
            d.on_key(ModalKey::Byte(b'y'), term),
            DetailKey::Copy("$0.5000".into())
        );
        assert_eq!(d.on_key(ModalKey::Esc, term), DetailKey::Close);
        assert_eq!(d.on_key(ModalKey::Byte(b'q'), term), DetailKey::Close);
        let empty = SessionDetail::new("t", Vec::new(), Vec::new(), String::new());
        assert_eq!(empty.popup.chrome.footer.as_deref(), Some("esc close"));
    }
}

/// Land one fetched token answer: paints only a modal still open on the
/// same key with its tokens still pending, so a stale answer never paints
/// another session's numbers. True when the caller must repaint.
pub(crate) fn apply_token_answer(view: &mut View, key: &str, tokens: Option<Value>) -> bool {
    let Some(b) = view.messages_board.as_mut() else {
        return false;
    };
    let Some(d) = b.detail.as_mut() else {
        return false;
    };
    if d.key != key || !d.tokens_pending {
        return false;
    }
    if let Some(tokens) = tokens {
        apply_tokens(d, &tokens);
    }
    d.tokens_pending = false;
    true
}
