//! The opencode transport for thread permission asks: list a session's
//! pending asks, read them as [`ThreadAsk`], and reply. The decision is
//! [`crate::thread_permission`]'s; this module only speaks HTTP.
//!
//! Two contracts, measured 2026-11-11:
//!
//! - V1 (1.18.33, the live shared serve): `GET /permission?directory=<cwd>`
//!   lists every pending ask of that directory's instance (with no
//!   `directory` it reads `[]` while an ask waits). A row is `{id, sessionID,
//!   permission, patterns[], metadata, always[], tool}`. The reply is `POST
//!   /permission/{id}/reply?directory=<cwd>` with `{reply, message?}`. 1.18.33
//!   also serves the `/api` routes, but its asks never show there.
//! - V2 (2.x docs, HTTP API.md): `GET /api/session/{sid}/permission` answers
//!   `{data: [{id, sessionID, action, resources[]}]}`; the reply is `POST
//!   /api/session/{sid}/permission/{id}/reply` with `{decision, message?}`.
//!
//! fno never replies `always`: it saves a rule, and fno owns no permission
//! layer. A reject carries a message, which the model reads as the tool's
//! refusal (`The user rejected permission ... with the following feedback`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::opencode_serve::http_json;
use crate::thread_permission::{answer_command, clipped, quoted, visible, Answer, ThreadAsk};

const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// The ways a thread-lane call to an opencode serve fails.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LaneError {
    /// The HTTP exchange failed before a status came back.
    #[error("{0}")]
    Transport(String),
    /// The serve answered a status the route does not succeed with.
    #[error("{route} answered {status}: {body}")]
    Status {
        route: String,
        status: u16,
        body: String,
    },
    /// A body did not parse as the contract's frame.
    #[error("{what} parse: {source}")]
    Parse {
        what: &'static str,
        #[source]
        source: serde_json::Error,
    },
    /// The serve stayed unreachable past the driver's limit.
    #[error("serve unreachable for {secs}s: {last}")]
    Unreachable { secs: u64, last: Box<LaneError> },
    /// A driver file (its spec or its answer lock) failed.
    #[error("{what} {}: {source}", path.display())]
    File {
        what: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// `--answer` named a choice other than allow_once or deny.
    #[error("--answer takes allow_once or deny, not {0:?}")]
    BadChoice(String),
    /// No ask is pending for the session.
    #[error("no permission ask is pending for session {0}")]
    NothingPending(String),
    /// A grant named no ask, so it could land on one the user never read.
    #[error("a grant names the ask it is for: add --approval <token> from its question. Pending now: {0}")]
    TokenMissing(String),
    /// The named ask was answered, lapsed, or belongs to another session.
    #[error("ask {token} is not pending, so nothing was sent. Pending now: {pending}")]
    TokenNotPending { token: String, pending: String },
    /// Part of the ask is not shown, so nobody can read what a grant allows.
    #[error("ask {0} does not show all that a grant would allow, so a grant is refused; deny it")]
    ScopeHidden(String),
    /// The turn driver binary is not installed.
    #[error(
        "the worker lane is unavailable: no fno image found (set FNO_AGENT_WORKER, or install fno)"
    )]
    NoDriver,
}

/// One `http_json` call with its transport error typed.
pub(crate) fn call(
    base_url: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    token: &str,
    timeout: Duration,
) -> Result<(u16, String), LaneError> {
    http_json(base_url, method, path, body, Some(token), timeout).map_err(LaneError::Transport)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Contract {
    V1,
    V2,
}

impl Contract {
    /// The contract a serve's `/global/health` version names.
    pub(crate) fn of_version(version: &str) -> Self {
        if crate::opencode_serve::version_at_least(
            version,
            crate::opencode_serve::OPENCODE_V2_FLOOR,
        ) {
            Contract::V2
        } else {
            Contract::V1
        }
    }
}

/// Where to reach one serve.
pub(crate) struct Serve<'a> {
    pub base_url: &'a str,
    pub token: &'a str,
    pub contract: Contract,
}

/// One pending ask as the serve reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pending {
    pub request_id: String,
    pub session_id: String,
    pub action: String,
    pub resources: Vec<String>,
    /// Every other field of the row, such as an edit's `metadata.diff`.
    pub details: Map<String, Value>,
}

/// Row fields that widen nothing: the rule an `always` reply would save, which
/// fno never sends, and the ids of the tool call.
const NO_SCOPE: [&str; 2] = ["always", "tool"];
/// A request longer than this does not fit its question, and no other page
/// shows it.
const SCOPE_CHARS: usize = 8000;

impl Pending {
    fn named(&self) -> String {
        let resources: Vec<String> = self.resources.iter().map(|r| quoted(r)).collect();
        resources.join(", ")
    }

    fn metadata_value(&self, at: &str) -> Option<&Value> {
        self.details
            .iter()
            .find(|(key, _)| *key == "metadata")?
            .1
            .pointer(at)
    }

    fn metadata(&self, at: &str) -> Option<&str> {
        self.metadata_value(at)?.as_str()
    }

    fn is_shell(&self) -> bool {
        matches!(self.action.as_str(), "bash" | "shell")
    }

    /// The act for the question's title: a shell ask's whole command line, or
    /// what the ask names.
    fn act(&self) -> String {
        match self.metadata("/command").filter(|_| self.is_shell()) {
            Some(command) => quoted(command),
            None => self.named(),
        }
    }

    /// Everything the ask carries, escaped and on one line.
    pub(crate) fn scope(&self) -> String {
        let mut scope = format!("{} {}", visible(&self.action), self.named());
        for (key, value) in &self.details {
            if NO_SCOPE.contains(&key.as_str()) || is_empty(value) {
                continue;
            }
            scope.push_str(&format!(
                "; {} {}",
                visible(key),
                visible(&value.to_string())
            ));
        }
        scope
    }

    /// A person can read all that a grant would allow. An edit that names only
    /// its file does not say what it writes. A shell ask names the commands it
    /// matched against the rules and leaves out `cd` and variable assignments,
    /// so `D=$HOME; rm -rf $D` reads `rm -rf $D`: only `metadata.command` is the
    /// line that runs.
    pub(crate) fn grantable(&self) -> bool {
        let names = self.resources.iter().any(|r| !r.trim().is_empty());
        let filled = |at: &str| {
            self.metadata(at)
                .is_some_and(|text| !text.trim().is_empty())
        };
        let whole = match self.action.as_str() {
            "edit" => {
                filled("/diff")
                    || self
                        .metadata_value("/files")
                        .and_then(Value::as_array)
                        .is_some_and(|files| {
                            !files.is_empty()
                                && files.iter().all(|file| {
                                    file.pointer("/patch")
                                        .and_then(Value::as_str)
                                        .is_some_and(|patch| !patch.trim().is_empty())
                                })
                        })
            }
            _ if self.is_shell() => filled("/command"),
            _ => true,
        };
        names && whole && self.scope().chars().count() <= SCOPE_CHARS
    }

    /// The scope, or its head when the question cannot hold it.
    pub(crate) fn scope_for_question(&self) -> String {
        if self.scope().chars().count() <= SCOPE_CHARS {
            return self.scope();
        }
        clipped(
            &self.scope(),
            "too long to show here, so it takes deny only",
        )
    }
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(list) => list.is_empty(),
        Value::Object(map) => map.is_empty(),
        _ => false,
    }
}

#[derive(Deserialize)]
struct V1Request {
    id: String,
    #[serde(rename = "sessionID")]
    session_id: String,
    permission: String,
    #[serde(default)]
    patterns: Vec<String>,
    #[serde(flatten)]
    details: Map<String, Value>,
}

#[derive(Deserialize)]
struct V2Request {
    id: String,
    #[serde(rename = "sessionID")]
    session_id: String,
    action: String,
    #[serde(default)]
    resources: Vec<String>,
    #[serde(flatten)]
    details: Map<String, Value>,
}

#[derive(Deserialize)]
struct V2List {
    data: Vec<V2Request>,
}

/// Percent-encode a path for the `?directory=` query value: every byte
/// outside the RFC 3986 unreserved set plus `/` becomes `%XX`.
pub(crate) fn encode_query_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn dir_query(cwd: &Path) -> String {
    format!("directory={}", encode_query_path(&cwd.to_string_lossy()))
}

/// The pending asks of `session_id`, oldest first.
pub(crate) fn list_pending(
    serve: &Serve,
    cwd: &Path,
    session_id: &str,
) -> Result<Vec<Pending>, LaneError> {
    let path = match serve.contract {
        Contract::V1 => format!("/permission?{}", dir_query(cwd)),
        Contract::V2 => format!("/api/session/{session_id}/permission"),
    };
    let (status, body) = call(
        serve.base_url,
        "GET",
        &path,
        None,
        serve.token,
        CALL_TIMEOUT,
    )?;
    if status != 200 {
        return Err(LaneError::Status {
            route: format!("GET {path}"),
            status,
            body: String::new(),
        });
    }
    let parse = |source| LaneError::Parse {
        what: "permission list",
        source,
    };
    let rows: Vec<Pending> = match serve.contract {
        Contract::V1 => serde_json::from_str::<Vec<V1Request>>(&body)
            .map_err(parse)?
            .into_iter()
            .map(|r| Pending {
                request_id: r.id,
                session_id: r.session_id,
                action: r.permission,
                resources: r.patterns,
                details: r.details,
            })
            .collect(),
        Contract::V2 => serde_json::from_str::<V2List>(&body)
            .map_err(parse)?
            .data
            .into_iter()
            .map(|r| Pending {
                request_id: r.id,
                session_id: r.session_id,
                action: r.action,
                resources: r.resources,
                details: r.details,
            })
            .collect(),
    };
    Ok(rows
        .into_iter()
        .filter(|p| p.session_id == session_id)
        .collect())
}

/// Allow once, or reject with the text the model reads.
pub(crate) enum Reply<'a> {
    Once,
    Reject(&'a str),
}

/// Send one reply. An answer other than 200 is an error naming the status;
/// the ask stays pending on the serve.
pub(crate) fn reply(serve: &Serve, cwd: &Path, p: &Pending, r: Reply) -> Result<(), LaneError> {
    let (word, message) = match r {
        Reply::Once => ("once", None),
        Reply::Reject(m) => ("reject", Some(m)),
    };
    let (path, key) = match serve.contract {
        Contract::V1 => (
            format!("/permission/{}/reply?{}", p.request_id, dir_query(cwd)),
            "reply",
        ),
        Contract::V2 => (
            format!(
                "/api/session/{}/permission/{}/reply",
                p.session_id, p.request_id
            ),
            "decision",
        ),
    };
    let mut body = serde_json::Map::new();
    body.insert(key.to_string(), json!(word));
    if let Some(m) = message {
        body.insert("message".to_string(), json!(m));
    }
    let body = Value::Object(body);
    let (status, text) = call(
        serve.base_url,
        "POST",
        &path,
        Some(&body),
        serve.token,
        CALL_TIMEOUT,
    )?;
    if status == 200 || status == 204 {
        Ok(())
    } else {
        Err(LaneError::Status {
            route: format!("POST {path}"),
            status,
            body: text.chars().take(120).collect(),
        })
    }
}

/// Carry out a ladder answer. A hold sends nothing: the ask waits on the
/// serve for the user. A failed reply is journaled and the ask stays pending;
/// it is never retried with `always`.
pub(crate) fn answer(
    serve: &Serve,
    cwd: &Path,
    p: &Pending,
    a: &Answer,
    events: &Path,
) -> Result<(), LaneError> {
    let sent = match a {
        Answer::Allow => reply(serve, cwd, p, Reply::Once),
        Answer::ModelNote(m) => reply(serve, cwd, p, Reply::Reject(m)),
        Answer::HoldForUser { .. } => return Ok(()),
    };
    if let Err(e) = &sent {
        crate::claude_ask::emit_event(
            events,
            "thread_permission_reply_failed",
            &[
                ("harness", json!("opencode")),
                ("session_id", json!(p.session_id)),
                ("request_id", json!(p.request_id)),
                ("error", json!(e.to_string())),
            ],
        );
    }
    sent
}

/// The user's permission rules the serve reads for `cwd`. With fno writing
/// no permission key, these are the user's own. 1.x answers one merged
/// `permission` map. 2.x answers the config documents in load order, each
/// with its own `permissions` rule list; their concatenation is the order
/// the rules evaluate in.
pub(crate) fn user_rules(serve: &Serve, cwd: &Path) -> Value {
    let path = match serve.contract {
        Contract::V1 => format!("/config?{}", dir_query(cwd)),
        Contract::V2 => format!("/api/config?{}", dir_query(cwd)),
    };
    #[derive(Deserialize)]
    struct Config {
        #[serde(default)]
        permission: Value,
    }
    #[derive(Deserialize)]
    struct Info {
        #[serde(default)]
        permissions: Vec<Value>,
    }
    #[derive(Deserialize)]
    struct Document {
        info: Option<Info>,
    }
    let Ok((200, body)) = call(
        serve.base_url,
        "GET",
        &path,
        None,
        serve.token,
        CALL_TIMEOUT,
    ) else {
        return Value::Null;
    };
    match serve.contract {
        Contract::V1 => serde_json::from_str::<Config>(&body)
            .map(|c| c.permission)
            .unwrap_or(Value::Null),
        Contract::V2 => serde_json::from_str::<Vec<Document>>(&body)
            .map(|docs| {
                Value::Array(
                    docs.into_iter()
                        .filter_map(|d| d.info)
                        .flat_map(|i| i.permissions)
                        .collect(),
                )
            })
            .unwrap_or(Value::Null),
    }
}

/// The user's rules evaluate `action` on some resource to `ask`. A 1.x map
/// flattens in order (`"bash": "ask"` is pattern `*`); a 2.x list is already
/// flat (`{action, resource, effect}`). The last matching rule wins, and no
/// match is no user rule (opencode's own defaults are not in the config).
pub(crate) fn user_rule_asks(rules: &Value, action: &str, resources: &[String]) -> bool {
    let mut flat: Vec<(&str, &str, &str)> = Vec::new();
    match rules {
        Value::Object(map) => {
            for (perm, v) in map {
                match v {
                    Value::String(a) => flat.push((perm.as_str(), "*", a.as_str())),
                    Value::Object(patterns) => {
                        for (pat, a) in patterns {
                            if let Some(a) = a.as_str() {
                                flat.push((perm.as_str(), pat.as_str(), a));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Value::Array(list) => {
            #[derive(Deserialize)]
            struct Rule<'a> {
                action: &'a str,
                resource: &'a str,
                effect: &'a str,
            }
            flat.extend(
                list.iter()
                    .filter_map(|v| Rule::deserialize(v).ok())
                    .map(|r| (r.action, r.resource, r.effect)),
            );
        }
        _ => return false,
    }
    let glob = crate::state_root_drift::glob_match;
    resources.iter().any(|res| {
        flat.iter()
            .rev()
            .find(|(perm, pat, _)| glob(perm, action) && glob(pat, res))
            .is_some_and(|(_, _, a)| *a == "ask")
    })
}

/// A pending ask in the ladder's words.
pub(crate) fn thread_ask(
    p: &Pending,
    cwd: &Path,
    worker: Option<&str>,
    user_rule: bool,
) -> ThreadAsk {
    let grantable = p.grantable();
    ThreadAsk {
        harness: "opencode".to_string(),
        session_id: p.session_id.clone(),
        request_id: p.request_id.clone(),
        action: p.action.clone(),
        resources: p.resources.clone(),
        cwd: cwd.to_path_buf(),
        worker: worker.map(str::to_string),
        user_rule,
        shown: clipped(
            &p.act(),
            if grantable {
                "the Evidence section has all of it"
            } else {
                "fno refuses a grant for this ask"
            },
        ),
        grantable,
        evidence: format!(
            "opencode session {}, ask {}; the whole request: {}; a person answers it with: {}",
            p.session_id,
            p.request_id,
            p.scope_for_question(),
            answer_command(
                worker.unwrap_or(&p.session_id),
                if grantable { "allow_once|deny" } else { "deny" },
                &p.request_id
            )
        ),
        listed: false,
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)] // asserts index fixed-size fake replies
#[path = "opencode_permission_tests.rs"]
pub(crate) mod tests;
