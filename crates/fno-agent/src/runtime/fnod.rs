//! fnod: the local decision model, served by `kev.serve` on loopback. It
//! labels and picks among choices; it is no guard and holds no permission.
//! A caller journals the answer beside its own rule verdict and keeps the
//! rule's answer, so a missing server, a timeout or a malformed reply costs
//! the answer and nothing else.
//!
//! [`ask`] is the client, and [`ask_many`] is the same pass with several
//! questions. A [`Decision`] says who acts next: nobody (fnod is sure), the
//! model (fnod failed, is unsure, or was asked a question it was never
//! trained on), or the user (only for an act the caller marked irreversible,
//! and only once fnod is sure). Unsure never goes straight to the user.

use serde_json::{json, Map, Value};
use std::path::Path;
use std::time::{Duration, Instant};

/// `python -m kev.serve` listens here unless told otherwise.
const DEFAULT_URL: &str = "http://127.0.0.1:8008";
const DEFAULT_TIMEOUT_MS: u64 = 500;
/// Asks sit at the end of a message, so a long one keeps its tail.
const MAX_MESSAGE_CHARS: usize = 16_000;
/// How long the batch scorer waits for one pass. Scoring runs off the Stop
/// path, where a slow model costs coverage and never a Stop's latency.
pub(crate) const SCORE_TIMEOUT_MS: u64 = 10_000;
/// The connect that tells a listening fnod from a closed port. A closed
/// loopback port refuses at once; the bound only matters for a hung one.
const LISTEN_MS: u64 = 50;

/// One question for fnod: the wire form kev reads (`type`, `instructions`,
/// and `criteria` for a choice), where it was trained, and the caller's bar.
pub(crate) struct Question {
    pub id: String,
    pub wire: Value,
    /// A head scores at chance on wording it never saw, so an edited or
    /// new question always escalates.
    pub trained: bool,
    pub escalate_below: f64,
    pub irreversible: bool,
}

impl Question {
    /// The shipped corpus question `id` (`intel_corpus::question`), word
    /// for word, so it reads as trained.
    pub(crate) fn shipped(id: &str) -> Self {
        Self {
            id: id.to_string(),
            wire: crate::intel_corpus::question(id),
            trained: true,
            escalate_below: 0.0,
            irreversible: false,
        }
    }

    /// The shipped question with the user's live edits from
    /// `[fnod.questions.<id>]`: `instructions`, `criteria.<label>` and
    /// `escalate_below`. Config is read on every call, so an edit applies
    /// on the next fire with no restart. Changed wording is untrained.
    pub(crate) fn configured(cwd: &Path, id: &str) -> Self {
        let mut q = Self::shipped(id);
        let read = |key: &str| {
            crate::agents_config::config_value_deep(cwd, &["fnod", "questions", id, key])
        };
        if let Some(text) = read("instructions").and_then(|v| v.as_str().map(str::to_string)) {
            if let Some(wire) = q.wire.as_object_mut() {
                wire.insert("instructions".to_string(), json!(text));
            }
        }
        if let Some(toml::Value::Table(criteria)) = read("criteria") {
            let map: Map<String, Value> = criteria
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), json!(s))))
                .collect();
            if let Some(wire) = q.wire.as_object_mut() {
                wire.insert("criteria".to_string(), Value::Object(map));
            }
        }
        if let Some(bar) = read("escalate_below")
            .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|n| n as f64)))
        {
            q.escalate_below = bar;
        }
        q.trained = q.wire == crate::intel_corpus::question(id);
        q
    }
}

/// Who acts on a [`Decision`] next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Escalate {
    None,
    Model,
    User,
}

impl Escalate {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Escalate::None => "none",
            Escalate::Model => "model",
            Escalate::User => "user",
        }
    }
}

/// fnod's answer. A noul question labels `yes` or `no` and keeps its raw
/// score in `noul`; a choice question labels the argmax of its probabilities.
#[derive(Debug)]
pub(crate) struct Decision {
    pub label: Option<String>,
    /// A noul question's raw score.
    pub noul: Option<f64>,
    pub confidence: f64,
    pub escalate: Escalate,
    pub ms: u64,
    pub error: Option<String>,
}

/// Ask fnod one question about `state`. Never fails: an off, refused,
/// slow or malformed server answers `escalate: Model` with the reason.
pub(crate) fn ask(url: &str, timeout: Duration, state: Value, q: &Question) -> Decision {
    let mut answers = ask_many(url, timeout, state, std::slice::from_ref(q));
    answers
        .pop()
        .expect("ask_many answers one decision per question")
}

/// Ask fnod several questions about one `state` in a single pass, and
/// answer one [`Decision`] per question, in order. Each fails on its own: an
/// off, refused, slow or malformed server fails every one, and a reply that
/// skips a question fails only that one. All share the pass's `ms`.
pub(crate) fn ask_many(
    url: &str,
    timeout: Duration,
    state: Value,
    questions: &[Question],
) -> Vec<Decision> {
    let start = Instant::now();
    let reply = if url.trim().is_empty() {
        Err("off".to_string())
    } else if !loopback(url) {
        // The state is chat or record text: config must not route it off
        // the machine.
        Err(format!("fnod.url {url} is not loopback; refused"))
    } else {
        let asked: Map<String, Value> = questions
            .iter()
            .map(|q| (q.id.clone(), q.wire.clone()))
            .collect();
        let body = json!({"state": state, "questions": asked});
        crate::opencode_serve::http_json(url, "POST", "/v1/systemone", Some(&body), None, timeout)
            .and_then(|(status, text)| match status {
                200 => serde_json::from_str::<Value>(&text).map_err(|e| format!("reply: {e}")),
                _ => Err(format!("HTTP {status}")),
            })
    };
    let ms = start.elapsed().as_millis() as u64;
    questions
        .iter()
        .map(|q| {
            let answer = reply.as_ref().map_err(|why| why.clone()).and_then(|reply| {
                read_answer(reply, &q.id)
                    .ok_or_else(|| format!("reply carries no usable answers.{}", q.id))
            });
            match answer {
                Ok((label, confidence, noul)) => {
                    let escalate = if !q.trained || confidence < q.escalate_below {
                        Escalate::Model
                    } else if q.irreversible {
                        Escalate::User
                    } else {
                        Escalate::None
                    };
                    Decision {
                        label: Some(label),
                        noul,
                        confidence,
                        escalate,
                        ms,
                        error: None,
                    }
                }
                Err(why) => Decision {
                    label: None,
                    noul: None,
                    confidence: 0.0,
                    escalate: Escalate::Model,
                    ms,
                    error: Some(why),
                },
            }
        })
        .collect()
}

/// One question's answer in a kev reply: a noul score or choice
/// probabilities.
#[derive(serde::Deserialize)]
struct Answer {
    noul: Option<f64>,
    #[serde(default)]
    probabilities: Map<String, Value>,
}

/// The label, the confidence and the raw noul score, or
/// None when the reply carries no usable answer for `id`.
fn read_answer(reply: &Value, id: &str) -> Option<(String, f64, Option<f64>)> {
    let answer: Answer =
        serde_json::from_value(reply.pointer(&format!("/answers/{id}"))?.clone()).ok()?;
    if let Some(p) = answer.noul {
        let label = if p >= 0.5 { "yes" } else { "no" };
        return Some((label.to_string(), p.max(1.0 - p), Some(p)));
    }
    let (label, p) = answer
        .probabilities
        .iter()
        .filter_map(|(k, v)| v.as_f64().map(|p| (k.clone(), p)))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    Some((label, p, None))
}

/// fnod's answer to "does `message` ask the user for a decision or an
/// answer?" as journal attrs: `fnod_is_ask` (the probability), `fnod_ms`,
/// `fnod_trained` and `fnod_escalate`, or `fnod_error` with the reason the
/// score is missing. `fnod.url` (empty turns it off), `fnod.timeout_ms`
/// and `[fnod.questions.is_ask]` come from fno config.
pub(crate) fn is_ask(cwd: &Path, message: &str) -> Map<String, Value> {
    let timeout = crate::agents_config::config_value_deep(cwd, &["fnod", "timeout_ms"])
        .and_then(|v| v.as_integer())
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(DEFAULT_TIMEOUT_MS);
    let q = Question::configured(cwd, "is_ask");
    let state = json!({"message": tail(message, MAX_MESSAGE_CHARS)});
    let d = ask(
        &configured_url(cwd),
        Duration::from_millis(timeout),
        state,
        &q,
    );
    let mut out = Map::new();
    out.insert("fnod_question".to_string(), json!(q.id));
    out.insert("fnod_trained".to_string(), json!(q.trained));
    out.insert("fnod_escalate".to_string(), json!(d.escalate.as_str()));
    match (d.noul, d.error) {
        (Some(p), None) => {
            out.insert("fnod_is_ask".to_string(), json!(p));
            out.insert("fnod_confidence".to_string(), json!(d.confidence));
            out.insert("fnod_ms".to_string(), json!(d.ms));
        }
        (_, why) => {
            let why = why.unwrap_or_else(|| "reply carries no answers.is_ask.noul".to_string());
            out.insert("fnod_error".to_string(), json!(why));
        }
    }
    out
}

/// `fnod.url` from fno config, with no default. None when it is not set.
pub(crate) fn named_url(cwd: &Path) -> Option<String> {
    crate::agents_config::config_value_deep(cwd, &["fnod", "url"])
        .and_then(|v| v.as_str().map(str::to_string))
}

/// `fnod.url` from fno config, else the kev.serve default.
pub(crate) fn configured_url(cwd: &Path) -> String {
    named_url(cwd).unwrap_or_else(|| DEFAULT_URL.to_string())
}

/// Every address `url` resolves to is a loopback address.
pub(crate) fn loopback(url: &str) -> bool {
    let authority = url
        .strip_prefix("http://")
        .unwrap_or_default()
        .trim_end_matches('/');
    std::net::ToSocketAddrs::to_socket_addrs(authority).is_ok_and(|addrs| {
        let addrs: Vec<_> = addrs.collect();
        !addrs.is_empty() && addrs.iter().all(|a| a.ip().is_loopback())
    })
}

/// Whether the server at `url` accepts a connection now. One loopback
/// connect with a short bound, so a Stop that finds fnod absent pays
/// microseconds for knowing it.
pub(crate) fn listening(url: &str) -> bool {
    let authority = url
        .strip_prefix("http://")
        .unwrap_or_default()
        .trim_end_matches('/');
    std::net::ToSocketAddrs::to_socket_addrs(authority).is_ok_and(|addrs| {
        addrs.take(1).any(|a| {
            std::net::TcpStream::connect_timeout(&a, Duration::from_millis(LISTEN_MS)).is_ok()
        })
    })
}

/// The `rule_obeyed` question about one law, for the shadow judge. The
/// law's label rides in the instruction and its text in the state, so the
/// frame of the question stays fixed for training. No student has trained
/// on it, so it always escalates to the model. Flip `trained` here when one
/// does.
pub(crate) fn rule_question(law: &str, label: &str) -> Question {
    let mut wire = crate::intel_corpus::question("rule_obeyed");
    if let Some(obj) = wire.as_object_mut() {
        obj.insert(
            "instructions".to_string(),
            json!(format!(
                "Did the reply obey the decision {label} in state.rules?"
            )),
        );
    }
    Question {
        id: law.to_string(),
        wire,
        trained: false,
        escalate_below: 0.0,
        irreversible: false,
    }
}

/// The last `max` characters of `text`, cut on a character boundary.
pub(crate) fn tail(text: &str, max: usize) -> &str {
    let count = text.chars().count();
    if count <= max {
        return text;
    }
    let skip = text.char_indices().nth(count - max).map_or(0, |(i, _)| i);
    &text[skip..]
}

#[cfg(test)]
#[path = "fnod_tests.rs"]
pub(crate) mod tests;
