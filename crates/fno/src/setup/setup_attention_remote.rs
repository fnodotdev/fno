//! The `attention-remote` setup step: the phone reaches the board. It writes one `[[attention.sinks]]` ntfy row carrying `view_base_url`, one `[[web.invites]]` owner row, and the `tailscale serve` route for the web bridge, then prints the subscribe link and the HQ link. The push is only the alert; the page is the answer surface, so the bridge must run under launchd (the `web-bridge-agent` step) and the invites row this step writes is what lets the phone answer. The no-prompt path writes nothing and names the re-entry command.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::remote::tailnet::{Route, Tailnet};
use crate::setup_messaging::{machine, Ask, Outcome};

/// The re-entry command every skip names.
pub const REENTER: &str = "fno config setup run --only attention-remote";

const ENV_FILE: &str = "~/.fno/.env";

/// The default ntfy server.
const DEFAULT_SERVER: &str = "https://ntfy.sh";

/// The default web-bridge port the serve route maps.
const BRIDGE_PORT: u16 = 8722;
/// A config write the step could not make.
#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    #[error("{0}")]
    Config(String),
}

/// One ntfy sink row as the amend path reads it: type ntfy with string url and topic.
#[derive(serde::Deserialize)]
struct NtfySinkRow {
    #[serde(rename = "type")]
    kind: String,
    url: String,
    topic: String,
}

/// One ntfy sink row as the reachable check reads it: type ntfy with a non-empty string view base, since an empty one is a half-written row.
#[derive(serde::Deserialize)]
struct ViewSinkRow {
    #[serde(rename = "type")]
    kind: String,
    view_base_url: String,
}

/// One invite row as the owner-row check reads it.
#[derive(serde::Deserialize)]
struct InviteRow {
    email: String,
    #[serde(default)]
    role: String,
}

/// Whether this machine already carries an ntfy row with a `view_base_url`.
pub fn view_reachable(rows: &[Value]) -> bool {
    rows.iter().any(|r| {
        serde_json::from_value::<ViewSinkRow>(r.clone())
            .map(|s| s.kind == "ntfy" && !s.view_base_url.is_empty())
            .unwrap_or(false)
    })
}

/// The default topic: `fno-questions-` plus the machine id's safe characters, so two machines never share a public topic by accident.
pub fn default_topic(machine: &str) -> String {
    let safe: String = machine
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    format!("fno-questions-{safe}")
}

/// 32 random bytes as hex, the same mint shape the web bridge uses.
pub fn mint_token() -> Option<String> {
    use std::io::Read;
    let mut buf = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .ok()?;
    Some(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// The next sink rows for one run: the existing ntfy row gains the view base, or a fresh phone row is minted with its token written to the env file first. `None` names a half-finished step whose line already landed in `out`.
fn sink_rows_next(
    rows: &[Value],
    view_base: &str,
    ask: &mut dyn Ask,
    me: &str,
    home: &Path,
    out: &mut Outcome,
) -> Option<(Vec<Value>, String, String)> {
    // One ntfy row on this machine: amend it, never a duplicate push.
    let parse_ntfy = |r: &Value| {
        serde_json::from_value::<NtfySinkRow>(r.clone())
            .map(|s| s.kind == "ntfy")
            .unwrap_or(false)
    };
    let existing = rows.iter().position(|r| parse_ntfy(r));
    match existing {
        Some(i) => {
            let row = rows
                .get(i)
                .and_then(|r| serde_json::from_value::<NtfySinkRow>(r.clone()).ok())
                .expect("the position predicate parsed this same row");
            let mut next = rows.to_vec();
            if let Some(obj) = next.get_mut(i).and_then(|r| r.as_object_mut()) {
                obj.insert("view_base_url".to_string(), json!(view_base));
            }
            Some((next, row.url, row.topic))
        }
        None => {
            let topic = ask
                .line(&format!("ntfy topic (Enter = {}):", default_topic(me)))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| default_topic(me));
            let env = "FNO_SINK_PHONE_TOKEN".to_string();
            let token = mint_token().unwrap_or_default();
            if token.is_empty() {
                out.needs_human
                    .push("attention-remote: cannot mint a sink token".to_string());
                return None;
            }
            // The set validates the token, so the env write lands first, the
            // same order messaging uses.
            let env_file = home.join(".fno/.env");
            if let Err(e) = crate::setup_messaging::write_env(&env_file, &env, Some(&token)) {
                out.needs_human
                    .push(format!("attention-remote: cannot write {ENV_FILE}: {e}"));
                return None;
            }
            let mut next = rows.to_vec();
            next.push(json!({
                "name": "phone",
                "type": "ntfy",
                "url": DEFAULT_SERVER,
                "topic": topic,
                "token_env": env,
                "view_base_url": view_base,
            }));
            Some((next, DEFAULT_SERVER.to_string(), topic))
        }
    }
}

/// The HQ link line. A live bridge's token makes the link open as is; with no live bridge the line names where the token will live and the command that prints a ready link. The token belongs to one bridge start, so a restart makes this link answer 401 and `fno mux serve --web` prints a new one.
fn hq_link_line(view_base: &str, bridge_token: Option<&str>) -> String {
    match bridge_token.filter(|t| !t.is_empty()) {
        Some(token) => format!(
            "attention-remote: HQ link {} (this token belongs to the running bridge; after a bridge restart, `fno mux serve --web` prints a fresh link)",
            crate::web_core::bridge_url(view_base, "/hq", "", token)
        ),
        None => format!(
            "attention-remote: HQ link {view_base}/hq#t=<bridge token> (no live bridge to read the token from; start one with `fno mux serve --web`, which prints a ready link)"
        ),
    }
}

/// The prompting step. `rows` are the current `attention.sinks` rows, `invites` the current `web.invites` rows; `set_sinks` and `set_invites` are the validated `fno config set` doors; `tailnet` names this machine and routes the bridge.
pub fn step(
    rows: Vec<Value>,
    invites: Vec<Value>,
    ask: &mut dyn Ask,
    set_sinks: &dyn Fn(&str) -> Result<PathBuf, RemoteError>,
    set_invites: &dyn Fn(&str) -> Result<PathBuf, RemoteError>,
    tailnet: &mut dyn Tailnet,
    home: &Path,
    bridge_token: Option<&str>,
) -> Outcome {
    let mut out = Outcome::default();
    let me = machine();
    let (dns, login) = match tailnet.status().map(|s| (s.dns_name, s.login)) {
        Ok((Some(dns), Some(login))) => (dns, login),
        Ok(_) => {
            out.needs_human.push(
                "attention-remote: tailscale status names no DNS name and login; is this machine on a tailnet?".to_string(),
            );
            return out;
        }
        Err(e) => {
            out.needs_human.push(format!("attention-remote: {e}"));
            return out;
        }
    };
    let view_base = format!("https://{dns}");
    let (next_rows, url, topic) = match sink_rows_next(&rows, &view_base, ask, &me, home, &mut out)
    {
        Some(next) => next,
        None => return out,
    };
    // Fill the invites owner row: the tailnet login answers the HQ door. A row
    // the login already holds below editor cannot answer, so it is lifted.
    let mut next_invites = invites.clone();
    let mine = next_invites.iter().position(|r| {
        serde_json::from_value::<InviteRow>(r.clone())
            .map(|s| s.email == login)
            .unwrap_or(false)
    });
    let owner_row = json!({
        "email": login,
        "scope": "*",
        "role": "owner",
    });
    match mine {
        None => next_invites.push(owner_row),
        Some(i) => {
            let role = next_invites
                .get(i)
                .and_then(|r| serde_json::from_value::<InviteRow>(r.clone()).ok())
                .map(|r| r.role)
                .unwrap_or_default();
            if !matches!(
                role.trim().to_ascii_lowercase().as_str(),
                "owner" | "editor"
            ) {
                if let Some(slot) = next_invites.get_mut(i) {
                    *slot = owner_row;
                }
                out.done.push(format!(
                    "attention-remote: invite for {login} was role \"{role}\" and cannot answer; set to owner"
                ));
            }
        }
    }
    // The serve route: the bridge port mapped at the tailnet root.
    let board = Route {
        path: "/".to_string(),
        port: BRIDGE_PORT,
    };
    match tailnet.install_route(&board) {
        Ok(line) => {
            out.done
                .push(format!("attention-remote: serve route set: {line}"));
        }
        Err(e) => {
            out.needs_human.push(format!(
                "attention-remote: the serve route needs a human: {} ({e})",
                board.command()
            ));
        }
    }
    if let Err(e) = set_sinks(&Value::Array(next_rows).to_string()) {
        out.needs_human
            .push(format!("attention-remote: cannot write the sink row: {e}"));
    } else {
        out.done.push(format!(
            "attention-remote: subscribe to {url}/{topic} in the ntfy app",
            url = url.trim_end_matches('/'),
        ));
        out.done.push(hq_link_line(&view_base, bridge_token));
    }
    if let Err(e) = set_invites(&Value::Array(next_invites).to_string()) {
        out.needs_human.push(format!(
            "attention-remote: cannot write the invites row: {e}"
        ));
    }
    out
}

/// The no-prompt summary line.
pub fn summary_line(rows: &[Value]) -> String {
    if view_reachable(rows) {
        "attention-remote: configured".to_string()
    } else {
        format!("attention-remote: skipped - set it up later with `{REENTER}`")
    }
}

#[cfg(test)]
mod tests {
    use super::hq_link_line;

    #[test]
    fn the_hq_link_carries_the_live_token_or_names_the_start_command() {
        let live = hq_link_line("https://m.tail.ts.net", Some("tok123"));
        assert!(live.contains("https://m.tail.ts.net/hq#t=tok123"), "{live}");
        for none in [None, Some("")] {
            let line = hq_link_line("https://m.tail.ts.net", none);
            assert!(line.contains("/hq#t=<bridge token>"), "{line}");
            assert!(line.contains("fno mux serve --web"), "{line}");
        }
    }
}
