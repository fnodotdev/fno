//! What ends a wait on a person, and may this session park on it?
//!
//! A wait on a machine (CI, a bot review, a merge slot, a local run) ends by
//! itself, so it keeps a watcher. A question, a lead's order and a merge
//! freeze end only when somebody acts, so the park has no timer: the answer,
//! a mail or a new head wakes the session. The worst failure is a park that
//! nothing can wake, so every name is checked against the records first, and a
//! session the daemon cannot wake never parks.

use super::holds::{QuestionGateStop, QUESTION_FAMILY_TYPES};
use super::Intent;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The claim lease of a park. The daemon's park sweep renews it.
pub(crate) const PARK_LEASE_MS: i64 = 24 * 60 * 60 * 1000;

/// What the session waits on, checked live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Hold {
    Question {
        id: String,
        text: String,
    },
    Lead {
        name: String,
        session: Option<String>,
    },
    Freeze {
        line: String,
    },
    /// A line the user has to type, with no question filed. No lead can give
    /// it, so no lead is told and nothing is raised.
    User,
}

impl Hold {
    /// The `on` word the park row carries.
    fn on(&self) -> &str {
        match self {
            Hold::Question { id, .. } => id,
            Hold::Lead { .. } => "lead",
            Hold::Freeze { .. } => "freeze",
            Hold::User => "user",
        }
    }

    fn describe(&self) -> String {
        match self {
            Hold::Question { id, text } => {
                format!("open question {}: '{text}'", crate::numbers::display(id))
            }
            Hold::Lead { name, .. } => format!("an order from its lead {name}"),
            Hold::Freeze { line } => line.clone(),
            Hold::User => "the user's own typed line".to_string(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct AskedQuestion {
    text: String,
    node: Option<String>,
    blocks: Vec<String>,
    /// The close, once there is one: the answer, or empty for a withdrawal.
    closed: Option<String>,
    /// The question that stands in for this one, when it closed as a copy.
    twin: Option<String>,
}

#[derive(Deserialize)]
struct QuestionRow {
    #[serde(rename = "type")]
    kind: String,
    data: QuestionData,
}

#[derive(Deserialize)]
struct QuestionData {
    question_id: Option<String>,
    question: Option<String>,
    node: Option<String>,
    blocks: Option<Vec<String>>,
    answer: Option<String>,
    duplicate_of: Option<String>,
}

/// Every question the journals hold, with its close.
pub(super) fn questions(journals: &[PathBuf]) -> HashMap<String, AskedQuestion> {
    let mut out: HashMap<String, AskedQuestion> = HashMap::new();
    let mut closes: HashMap<String, (String, Option<String>)> = HashMap::new();
    for line in journals
        .iter()
        .filter_map(|path| crate::loopcheck::event_lines_of(path, QUESTION_FAMILY_TYPES).ok())
        .flatten()
    {
        let Ok(row) = serde_json::from_str::<QuestionRow>(&line) else {
            continue;
        };
        let Some(id) = row.data.question_id else {
            continue;
        };
        match row.kind.as_str() {
            "operator_question" => {
                let text = row.data.question.unwrap_or_default();
                out.insert(
                    id,
                    AskedQuestion {
                        text: text.lines().next().unwrap_or("").chars().take(80).collect(),
                        node: row.data.node,
                        blocks: row.data.blocks.unwrap_or_default(),
                        closed: None,
                        twin: None,
                    },
                );
            }
            "operator_question_closed" => {
                // Two journals can carry one close; the one with words wins.
                let answer = row.data.answer.unwrap_or_default();
                let (seen, twin) = closes.entry(id).or_default();
                if seen.is_empty() {
                    *seen = answer;
                }
                *twin = twin.take().or(row.data.duplicate_of);
            }
            _ => {}
        }
    }
    for (id, (answer, twin)) in closes {
        let asked = out.entry(id).or_default();
        asked.closed = Some(answer);
        asked.twin = twin;
    }
    out
}

pub(super) type Lead = (String, Option<String>);

/// The live reads a park is checked against, injected so a test stages them.
pub(super) struct Records<'a> {
    pub questions: &'a HashMap<String, AskedQuestion>,
    /// The question id a typed `Q12`, `D34` or hash names.
    pub resolve: &'a dyn Fn(&str) -> Option<String>,
    /// The live lead that holds this node's scope: name and session.
    pub lead: &'a dyn Fn() -> Result<Option<Lead>, LeadUnread>,
    /// The live merge freeze over this session's PR.
    pub freeze: &'a dyn Fn() -> Option<String>,
    /// Whether this session's PR has a real red.
    pub red: &'a dyn Fn() -> bool,
}

/// Why a session cannot park on what it named.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum NoPark {
    #[error("no live merge freeze covers this PR, so nothing would end this wait")]
    NoFreeze,
    #[error(
        "no live lead holds this node, so nobody would end this wait. Ask with \
         `fno inbox outstanding ask` and park on that question"
    )]
    NoLead,
    #[error(transparent)]
    LeadUnread(#[from] LeadUnread),
    #[error(
        "no live merge freeze and no open question on this node holds it. Name what you wait \
         on: `on=\"<question id>\"`, `on=\"lead\"`, `on=\"freeze\"` or `on=\"user\"`"
    )]
    NamesNothing,
    #[error("{0} names no question on this machine, so no answer could wake you")]
    UnknownQuestion(String),
    #[error("{0} was withdrawn with no answer. Continue, or ask again")]
    Withdrawn(String),
    #[error("{0} closed with no answer. Ask again if you still need one")]
    NoTwin(String),
    #[error("{question} is answered: {answer}. Act on it")]
    Answered { question: String, answer: String },
    #[error("this PR has a red check. A fix is work you can do now")]
    RedCheck,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the lead could not be read ({0})")]
pub(super) struct LeadUnread(pub String);

/// The hold `on` names, or why this session cannot park on it. With no `on`
/// the node's own freeze or open question answers, which is how the older
/// `merge_hold` tag parks.
pub(super) fn hold_for(
    on: Option<&str>,
    node_id: &str,
    records: &Records<'_>,
) -> Result<Hold, NoPark> {
    let freeze = || (records.freeze)().map(|line| Hold::Freeze { line });
    let hold = match on.map(str::trim).filter(|on| !on.is_empty()) {
        Some("freeze") => freeze().ok_or(NoPark::NoFreeze)?,
        Some("user") => Hold::User,
        Some("lead") => {
            let (name, session) = (records.lead)()?.ok_or(NoPark::NoLead)?;
            Hold::Lead { name, session }
        }
        Some(typed) => question_hold(typed, records)?,
        None => freeze()
            .or_else(|| node_question(node_id, records))
            .ok_or(NoPark::NamesNothing)?,
    };
    if (records.red)() {
        return Err(NoPark::RedCheck);
    }
    Ok(hold)
}

fn question_hold(typed: &str, records: &Records<'_>) -> Result<Hold, NoPark> {
    let named = (records.resolve)(typed).unwrap_or_else(|| typed.to_string());
    // A wait on a copy is a wait on the question that stands.
    let id =
        crate::question_clear::standing_twin(&named, &|id| records.questions.get(id)?.twin.clone());
    let twin = id != named;
    let question = if twin {
        let stands = crate::numbers::display(&id);
        format!("{typed} is a duplicate of {stands}, which")
    } else {
        typed.to_string()
    };
    let Some(asked) = records.questions.get(&id) else {
        return Err(if twin {
            NoPark::NoTwin(question)
        } else {
            NoPark::UnknownQuestion(question)
        });
    };
    match asked.closed.as_deref() {
        None => Ok(Hold::Question {
            id,
            text: asked.text.clone(),
        }),
        Some(answer) if answer.trim().is_empty() && twin => Err(NoPark::NoTwin(question)),
        Some(answer) if answer.trim().is_empty() => Err(NoPark::Withdrawn(question)),
        Some(answer) => Err(NoPark::Answered {
            question,
            answer: answer.to_string(),
        }),
    }
}

/// The open question that names this node, as its subject or as blocked work.
fn node_question(node_id: &str, records: &Records<'_>) -> Option<Hold> {
    records
        .questions
        .iter()
        .filter(|(_, q)| {
            q.closed.is_none()
                && !node_id.is_empty()
                && (q.node.as_deref() == Some(node_id) || q.blocks.iter().any(|b| b == node_id))
        })
        .min_by_key(|(id, _)| id.as_str())
        .map(|(id, q)| Hold::Question {
            id: id.clone(),
            text: q.text.clone(),
        })
}

/// This fire's identity, as the gate resolved it.
pub(super) struct Fire<'a> {
    pub cwd: &'a Path,
    pub session_id: &'a str,
    pub node_id: &'a str,
    pub manifest: &'a str,
    pub head_sha: &'a str,
    pub journals: &'a [PathBuf],
    /// Whether the daemon can wake this session: its harness idles, and the
    /// daemon can reach its thread. A read, so it runs only before a park.
    pub can_wake: &'a dyn Fn() -> bool,
}

fn waits_on_a_person(reason: &str) -> bool {
    matches!(reason, "person" | "merge_hold")
}

/// Park a stop that no manifest owns, when the registry binds its session to
/// an open node. Quiet recovery judges such a worker by that row, so a wait
/// that leaves no park reads to it as a dead worker. The tag comes first: a
/// stop with no person wait reads nothing more. A visitor has no gate, so a
/// refused park or a failed read leaves the stop as it was.
pub(crate) fn park_visitor(cwd: &Path, session_ids: &[String], last_message: Option<&str>) {
    let Some(text) = last_message else {
        return;
    };
    let intent = super::intent::detect_intent_from_text(text);
    if !matches!(&intent, Intent::Watching { reason, .. } if waits_on_a_person(reason)) {
        return;
    }
    let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
        return;
    };
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return;
    };
    let Some((session_id, node_id, harness)) = registry.entries.iter().find_map(|row| {
        let id = row.harness_session_id.as_ref()?;
        let node = row.node.as_deref().filter(|node| !node.is_empty())?;
        session_ids
            .contains(id)
            .then_some((id.as_str(), node, row.harness.as_deref()))
    }) else {
        return;
    };
    if super::holds::node_is_done(cwd, node_id) {
        return;
    }
    let project_events = crate::paths::events_path(cwd);
    let global_events = crate::daemon::global_events_path(&home);
    let journals = super::holds::question_journals(&project_events, &global_events, cwd);
    let head_sha = super::gh_read::git_head_sha("git", cwd);
    let is_loop_run_child = std::env::var("FNO_DRIVER_LIB").is_ok();
    let can_wake = || {
        super::watch_lease::harness_can_idle(harness, is_loop_run_child)
            && super::watch_lease::daemon_can_reach(harness, "", session_id)
    };
    let fire = Fire {
        cwd,
        session_id,
        node_id,
        manifest: "",
        head_sha: &head_sha,
        journals: &journals,
        can_wake: &can_wake,
    };
    let _ = person_gate(&intent, &fire, &|event_type, data| {
        super::fire_history::emit_to_both(&project_events, &global_events, event_type, data)
    });
}

/// The park decision for a stop that says it waits on a person. `None` when
/// the stop says no such thing, when the daemon could not wake the session
/// again, or when a decided question still lacks its decision record: the
/// question gates hold that first.
pub(super) fn person_gate(
    intent: &Intent,
    fire: &Fire<'_>,
    emit: &dyn Fn(&str, serde_json::Value),
) -> Option<QuestionGateStop> {
    let Intent::Watching { reason, pr, on, .. } = intent else {
        return None;
    };
    if !waits_on_a_person(reason)
        || !(fire.can_wake)()
        || !super::holds::scan_unrecorded_decisions(fire.journals, fire.session_id).is_empty()
    {
        return None;
    }
    let mut journals = fire.journals.to_vec();
    journals.push(crate::outstanding::sources(fire.cwd).questions);
    let questions = questions(&journals);
    let pr = super::watch_target(reason, pr.as_deref())
        .1
        .map(i64::unsigned_abs)
        .or_else(|| node_pr(fire.cwd, fire.node_id));
    let repo = pr.and_then(|pr| {
        super::pr_read::session_node_pr_repo(fire.cwd, pr)
            .or_else(|| crate::pr_status::cache::git_slug(fire.cwd))
    });
    let records = Records {
        questions: &questions,
        resolve: &|typed| crate::numbers::resolve_with_pull('q', typed),
        lead: &|| node_lead(fire.cwd, fire.node_id, fire.session_id),
        freeze: &|| {
            let home = crate::paths::AgentsHome::from_env_opt()?;
            crate::merge_freeze::holds_pr_line(&home, pr?, repo.as_deref())
        },
        red: &|| pr.is_some_and(|pr| is_red(fire, pr, repo.as_deref())),
    };
    Some(match hold_for(on.as_deref(), fire.node_id, &records) {
        Ok(hold) => park(&hold, pr, repo.as_deref(), fire, emit),
        Err(why) => {
            emit(
                "loop_check_question_gate",
                serde_json::json!({
                    "session_id": fire.session_id,
                    "gate": "person_refused",
                    "held": [on.as_deref().unwrap_or("")],
                }),
            );
            QuestionGateStop::Block {
                reason: format!("not parked: {why}."),
            }
        }
    })
}

/// Record the park and let the turn end. The termination row ends any older
/// watch; the park row after it is what the daemon's sweep reads. The fire
/// reports no terminal, so the stop hook finalizes nothing: the run goes on
/// after the answer, and its real end still files what it owes.
pub(super) fn park(
    hold: &Hold,
    pr: Option<u64>,
    repo: Option<&str>,
    fire: &Fire<'_>,
    emit: &dyn Fn(&str, serde_json::Value),
) -> QuestionGateStop {
    if let Some((key, holder)) = super::watch_lease::claim_pair(fire.manifest) {
        if let Err(error) = crate::claims::renew(&key, &holder, PARK_LEASE_MS, None) {
            eprintln!("loop-check: the park could not renew {key} ({error})");
        }
    }
    let message = format!(
        "parked on {}. No timer runs: the answer, a mail or a new head wakes this session.",
        hold.describe()
    );
    let mut row = serde_json::json!({
        "session_id": fire.session_id,
        "reason": "DoneAwaitingRuling",
        "message": message,
    });
    if let Hold::Question { id, .. } = hold {
        if let Some(fields) = row.as_object_mut() {
            fields.insert("question_id".into(), serde_json::json!(id));
        }
    }
    emit("termination", row);
    // The sweep counts this lead's beats, so a park nobody answers climbs.
    let lead_session = match hold {
        Hold::Lead { session, .. } => session.clone(),
        Hold::Freeze { .. } | Hold::Question { .. } | Hold::User => None,
    };
    let branch = super::git_bounded("git", &["branch", "--show-current"], fire.cwd)
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string());
    emit(
        "loop_check_question_gate",
        serde_json::json!({
            "session_id": fire.session_id,
            "gate": "person_park",
            "held": [hold.on()],
            "node": fire.node_id,
            "pr": pr,
            // The repo the freeze was read in. The sweep reads the same one:
            // a node's PR can live outside this checkout's origin.
            "repo": repo,
            "branch": branch,
            "cwd": fire.cwd,
            "lead_session": lead_session,
        }),
    );
    QuestionGateStop::Park { message }
}

fn node_pr(cwd: &Path, node_id: &str) -> Option<u64> {
    let store = crate::backlog::api::Store::new(&crate::graph_get::graph_path_for(cwd));
    let node = crate::backlog::api::node(&store, node_id).ok().flatten()?;
    let number = node.primary_pr?.number?;
    (number > 0).then(|| number.unsigned_abs())
}

/// The live lead that answers for the node, never the asking session itself.
fn node_lead(cwd: &Path, node_id: &str, session_id: &str) -> Result<Option<Lead>, LeadUnread> {
    use crate::owner_ladder::{resolve, world, Ask, Rung};
    let home = crate::paths::AgentsHome::from_env();
    let owner = resolve(
        &Ask {
            node: Some(node_id),
            from_session: Some(session_id),
            start: Rung::NodeLead,
        },
        &world(&home, cwd).map_err(LeadUnread)?,
    );
    Ok(owner
        .holder
        .filter(|_| owner.rung != Rung::User)
        .map(|name| (name, owner.session)))
}

/// A red on this checkout's own head, read off the newest stored status. A
/// missing answer is no proof of a red, so it never refuses a park.
fn is_red(fire: &Fire<'_>, pr: u64, repo: Option<&str>) -> bool {
    crate::pr_status::cache::cached_facts(fire.cwd, pr, repo)
        .is_some_and(|facts| facts.red && facts.head == fire.head_sha)
}

/// The identity of a wait that two stops in a row can share, or `None` for a
/// wait that repeats by design. CI, a merge slot and a local run end by
/// themselves however long they take.
pub(super) fn repeat_key(blocker: &str, pr: Option<i64>, fire: &Fire<'_>) -> Option<String> {
    if matches!(blocker, "ci" | "merge_slot" | "local") {
        return None;
    }
    let world = pr
        .map(i64::unsigned_abs)
        .and_then(|pr| {
            let repo = super::pr_read::session_node_pr_repo(fire.cwd, pr);
            crate::pr_status::cache::cached_facts(fire.cwd, pr, repo.as_deref())
        })
        .map(|facts| facts.world)
        .unwrap_or_default();
    Some(format!(
        "{blocker}|{}|{}|{world}",
        pr.unwrap_or(0),
        fire.head_sha
    ))
}

/// The key of the blocker a repeated wait raises: the reason, the run, and the
/// PR at its head. It holds no cached fact, which a refreshed read can change
/// while the wait stands.
pub(super) fn repeat_subject(blocker: &str, pr: Option<i64>, fire: &Fire<'_>) -> String {
    let at = digest8(&format!("{}|{}", pr.unwrap_or(0), fire.head_sha));
    format!("{blocker}-{}-{at}", digest8(fire.session_id))
}

pub(crate) fn digest8(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hex = format!("{:x}", Sha256::digest(text));
    hex.truncate(8);
    hex
}

/// Close each blocker this run's repeated waits raised that this stop no
/// longer carries. A review that posted or a deploy that landed ends the wait,
/// and nobody answers the row then, so it would climb for ever.
pub(super) fn settle_repeats(intent: &Intent, fire: &Fire<'_>, run: crate::burn_watch::Runner<'_>) {
    if fire.node_id.is_empty() {
        return;
    }
    let carried = match intent {
        Intent::Watching { reason, pr, .. } => {
            let (blocker, pr) = super::watch_target(reason, pr.as_deref());
            Some(repeat_subject(blocker, pr, fire))
        }
        _ => None,
    };
    let ours = format!("-{}-", digest8(fire.session_id));
    for (qid, key) in crate::question_ladder::open_blockers(Some(fire.node_id)) {
        if key.contains(&ours) && carried.as_deref() != Some(key.as_str()) {
            crate::question_ladder::close_over_wait(&qid, fire.cwd, &mut *run);
        }
    }
}

/// Who can end the hold a repeated wait stands on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum HeldBy {
    /// The key of the user's hold. It names no head and no session, so every
    /// worker the hold stops shares one card, and an answer settles it until
    /// a new hold.
    User(String),
    /// The lead set it and is there to lift it, so there is nothing to ask.
    LiveLead,
    /// No record names a setter, or the setter is gone.
    Unknown,
}

/// The setter of the hold on this PR, else of the hold on its node.
fn held_by(blocker: &str, pr: Option<i64>, fire: &Fire<'_>) -> HeldBy {
    use crate::pr_admission::HoldSetter;
    if !matches!(blocker, "outside_hold" | "merge_hold" | "unknown") {
        return HeldBy::Unknown;
    }
    let on_pr = pr.map(i64::unsigned_abs).and_then(|pr| {
        let slug = super::pr_read::session_node_pr_repo(fire.cwd, pr)
            .or_else(|| crate::pr_status::cache::git_slug(fire.cwd))?;
        let hold = crate::pr_admission::live_hold(fire.cwd, &slug, pr)?;
        let key = format!("hold-{}#{pr}-{}", slug.to_lowercase(), hold.id);
        Some((key, hold.setter))
    });
    let held = on_pr.or_else(|| {
        let graph = crate::graph_get::default_graph_path();
        let hold = crate::question_intake::node_hold(fire.node_id, &graph)?;
        let key = hold.key();
        let setter = if hold.set_by.eq_ignore_ascii_case("user") {
            HoldSetter::User
        } else {
            HoldSetter::Agent(hold.set_by)
        };
        Some((key, setter))
    });
    match held {
        Some((key, HoldSetter::User)) => HeldBy::User(key),
        Some((_, HoldSetter::Agent(by))) if is_live_lead(&by) => HeldBy::LiveLead,
        _ => HeldBy::Unknown,
    }
}

/// Whether `by`, a session id, its handle or a name, is a lead that is live.
fn is_live_lead(by: &str) -> bool {
    let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
        return false;
    };
    crate::territory::live_teams(&home.registry_json()).is_ok_and(|teams| {
        teams.iter().any(|team| {
            team.holder == by
                || team
                    .holder_session
                    .as_deref()
                    .is_some_and(|id| id == by || (by.len() >= 8 && id.starts_with(by)))
        })
    })
}

/// The second stop in a row with one wait and no changed fact: raise it to
/// the node's lead once. The watch keeps running, because a late review or an
/// outside deploy ends the wait with no answer from anybody. `held_since` is
/// the stamp of the earlier stop. Returns the line the stop message carries,
/// or `None` when this exact wait or the user's hold is already answered, or
/// a live lead holds it now.
pub(super) fn raise_repeat(
    blocker: &str,
    pr: Option<i64>,
    held_since: &str,
    fire: &Fire<'_>,
    run: crate::burn_watch::Runner<'_>,
) -> Option<String> {
    raise_held(
        held_by(blocker, pr, fire),
        blocker,
        pr,
        held_since,
        fire,
        run,
    )
}

/// [`raise_repeat`] once the holder is known.
pub(super) fn raise_held(
    held_by: HeldBy,
    blocker: &str,
    pr: Option<i64>,
    held_since: &str,
    fire: &Fire<'_>,
    run: crate::burn_watch::Runner<'_>,
) -> Option<String> {
    let (on_user, subject_key) = match held_by {
        HeldBy::LiveLead => return None,
        HeldBy::User(key) => (true, key),
        HeldBy::Unknown => (false, repeat_subject(blocker, pr, fire)),
    };
    let node = (!on_user).then_some(fire.node_id);
    if crate::question_ladder::blocker_answered(node, &subject_key) {
        return None;
    }
    let target = pr.map_or_else(|| "this node".to_string(), |pr| format!("PR #{pr}"));
    let unblock = match blocker {
        "review" => format!("Request the review of {target} again, or rule that it can go without"),
        "outside_hold" => format!("Clear the outside hold on {target}, or rule that it waits"),
        _ => format!("Tell the session what to do next on {target}"),
    };
    let hold = format!("the hold on {target}");
    let asked = if on_user { "the user" } else { "your lead" };
    let raised = crate::question_ladder::raise_blocker(
        fire.cwd,
        &crate::question_ladder::Blocker {
            node: Some(fire.node_id),
            key: &subject_key,
            what: &format!(
                "The worker on {} waits on {blocker} for {target} and has said so twice.",
                fire.node_id
            ),
            because: &format!(
                "The same wait has held since {held_since}, with the same head and no new review."
            ),
            unblock: &unblock,
            tried:
                "The stop gate compared the head, the PR state, CI and the reviews on both stops.",
            why: "A worker that only repeats itself gets unblocked by its lead",
            user_hold: on_user.then_some(hold.as_str()),
        },
        run,
    );
    Some(match raised {
        Ok(id) => format!(
            "this wait repeats with nothing changed, so {} asks {asked} about it",
            crate::numbers::display(&id)
        ),
        // The next repeat raises it again, so the watch still runs.
        Err(error) => format!(
            "this wait repeats with nothing changed, and raising it to {asked} failed ({error})"
        ),
    })
}
