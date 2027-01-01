//! The question ladder's vocabulary: the one class list every question
//! reader shares, and the `[questions.rules]` config that sorts each class
//! into who decides it. Defaults live here, so an unset table means them.

use crate::owner_ladder::{
    climb, owning_team, unanswered, world, Climb, Held, HolderBeat, Owner, World, BEAT_GRACE_SECS,
};
use crate::remote_leads::Reach;
use crate::territory::Team;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Every class a question, an escalation note or a traced decision names.
pub const CLASSES: &[&str] = &[
    "public-surface",
    "irreversible",
    "money-security",
    "outside-reach",
    "taste",
    "law-change",
    "gate-override",
    "none",
];

/// Who decides each class: `allow` the asker alone, `ask` a lead, `deny`
/// only the user (no agent rules it; it climbs to the user).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
}

impl Default for Rules {
    fn default() -> Self {
        let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect();
        Rules {
            allow: words(&["none"]),
            ask: words(&["public-surface", "gate-override"]),
            deny: words(&[
                "irreversible",
                "money-security",
                "outside-reach",
                "taste",
                "law-change",
            ]),
        }
    }
}

impl Rules {
    pub fn user_only(&self, class: &str) -> bool {
        self.deny.iter().any(|c| c == class)
    }

    pub fn asker_decides(&self, class: &str) -> bool {
        self.allow.iter().any(|c| c == class)
    }
}

/// The class `why_user:` names: exactly one class word, nothing else.
pub fn class_word(why: &str) -> Option<&'static str> {
    let why = why.trim();
    CLASSES
        .iter()
        .find(|c| c.eq_ignore_ascii_case(why))
        .copied()
}

/// The rules for a caller in `cwd`: the project config, then home, per key.
pub fn rules_for(cwd: &Path) -> Result<Rules, String> {
    rules_from_configs(&crate::lead_escalation::config_candidates(cwd))
}

fn rules_from_configs(candidates: &[PathBuf]) -> Result<Rules, String> {
    let tables: Vec<toml::Table> = candidates
        .iter()
        .filter_map(|c| crate::finalize::load_config_toml(c))
        .collect();
    let mut rules = Rules::default();
    let mut set: Vec<(&str, Vec<String>)> = Vec::new();
    for key in ["allow", "ask", "deny"] {
        let Some(value) = tables.iter().find_map(|t| {
            t.get("questions")?
                .as_table()?
                .get("rules")?
                .as_table()?
                .get(key)
                .cloned()
        }) else {
            continue;
        };
        let words: Vec<String> = value
            .as_array()
            .ok_or_else(|| format!("questions.rules.{key} must be a list of class words"))?
            .iter()
            .map(|w| w.as_str().unwrap_or("").to_string())
            .collect();
        if let Some(bad) = words.iter().find(|w| !CLASSES.contains(&w.as_str())) {
            return Err(format!(
                "questions.rules.{key} names {bad:?}, which is not a class; the classes are {}",
                CLASSES.join(", ")
            ));
        }
        set.push((key, words));
    }
    // A class a set key names leaves the default lists of the unset keys.
    for (key, words) in &set {
        for (other, list) in [
            ("allow", &mut rules.allow),
            ("ask", &mut rules.ask),
            ("deny", &mut rules.deny),
        ] {
            if other == *key {
                *list = words.clone();
            } else if !set.iter().any(|(k, _)| *k == other) {
                list.retain(|c| !words.contains(c));
            }
        }
    }
    for (key, words) in &set {
        for (other, others) in &set {
            if let Some(both) = (key < other)
                .then(|| words.iter().find(|w| others.contains(w)))
                .flatten()
            {
                return Err(format!(
                    "{both} is in both questions.rules.{key} and questions.rules.{other}"
                ));
            }
        }
    }
    Ok(rules)
}

/// True unless `questions.route` opts out (`direct` or `triage`) for a caller
/// in `cwd`: the ladder is the default.
pub fn ladder_on(cwd: &Path) -> bool {
    !matches!(
        crate::lead_escalation::route_for(cwd).as_deref(),
        Some("direct" | "triage")
    )
}

/// The recorded rung: who holds the row, and the check-in interval the
/// holder's beat clock and the board fallback count in.
fn rung_json(owner: &Owner, level: &str, beat_secs: i64) -> Value {
    json!({
        "level": level,
        "holder_session": owner.session,
        "holder_name": owner.holder,
        "scope": owner.scope,
        "beat_secs": beat_secs,
    })
}

/// The check-in interval a rung was placed with.
fn beat_secs(data: &Value) -> i64 {
    data.pointer("/rung/beat_secs")
        .and_then(Value::as_i64)
        .filter(|secs| *secs > 0)
        .unwrap_or(crate::lead_verdict_inputs::DEFAULT_CHECKIN_SECS)
}

/// The first rung for a question a worker asks from `session` on `node`: the
/// node's lead, its higher-up, or the least-loaded lead. `None` is the user
/// rung: the asker is a lead, or no lead holds a session to wake.
pub fn place(cwd: &Path, node: Option<&str>, session: Option<&str>) -> Option<Value> {
    place_class(cwd, node, session, None).ok().flatten()
}

/// The registry or the graph did not read, so no rung is known.
#[derive(Debug, thiserror::Error)]
#[error("the leads could not be read: {0}")]
pub(crate) struct WorldUnread(String);

/// [`place`] for a row whose class is known. A lead's own ask goes to the
/// user at once when only the user rules its class; a class a lead can rule
/// goes to the nearest lead above it.
pub(crate) fn place_class(
    cwd: &Path,
    node: Option<&str>,
    session: Option<&str>,
    class: Option<&str>,
) -> Result<Option<Value>, WorldUnread> {
    let home = crate::paths::AgentsHome::from_env();
    let w = world(&home, cwd).map_err(WorldUnread)?;
    let reach = crate::remote_leads::read(&home, session, w.now);
    Ok(place_in(&w, cwd, node, session, class, &reach))
}

/// [`place_class`] over a world the caller already read.
fn place_in(
    w: &World,
    cwd: &Path,
    node: Option<&str>,
    session: Option<&str>,
    class: Option<&str>,
    reach: &Reach,
) -> Option<Value> {
    use crate::owner_ladder::{resolve, Ask, Rung};
    let interval = crate::lead_verdict_inputs::checkin_interval_secs(cwd);
    if let Some(asker) = session.filter(|s| {
        w.teams
            .iter()
            .any(|t| t.holder_session.as_deref() == Some(*s))
    }) {
        let rules = rules_for(cwd).unwrap_or_default();
        return place_leads_ask(node, asker, class, &rules, w, interval);
    }
    if let Some(rung) = reach_rung(w, reach, node, session, interval) {
        return Some(rung);
    }
    let owner = resolve(
        &Ask {
            node,
            from_session: session,
            start: Rung::NodeLead,
        },
        w,
    );
    if owner.rung == Rung::User || owner.session.is_none() {
        return None;
    }
    let level = match owner.rung {
        Rung::NodeLead => "lead",
        Rung::HigherUp => "higher",
        _ => "least_loaded",
    };
    Some(rung_json(&owner, level, interval))
}

/// The first rung the local teams do not name: the lead who started the
/// asker, on any machine, else the node's lead on another machine. `None`
/// leaves the local ladder to place the row.
fn reach_rung(
    w: &World,
    reach: &Reach,
    node: Option<&str>,
    session: Option<&str>,
    interval: i64,
) -> Option<Value> {
    if let Some((team, machine)) = reach.parent_lead(&w.teams, session) {
        return Some(team_rung(team, machine, interval));
    }
    let node = node?;
    // Local first, so a scope held both here and there stays here.
    let teams: Vec<Team> = w
        .teams
        .iter()
        .cloned()
        .chain(reach.remote.iter().map(|r| r.team.clone()))
        .collect();
    let (owners, _) = crate::territory::node_owners(&teams, &w.entries, &w.projects);
    let team = owning_team(node, &teams, &owners)?;
    let remote = reach
        .remote
        .iter()
        .find(|r| r.team.holder_session == team.holder_session)?;
    (team.holder_session.as_deref() != session)
        .then(|| team_rung(team, Some(&remote.machine), interval))
}

/// A lead rung on `team`, with the machine when it sits on another one.
fn team_rung(team: &Team, machine: Option<&str>, interval: i64) -> Value {
    let owner = Owner {
        rung: crate::owner_ladder::Rung::NodeLead,
        scope: Some(team.scope.clone()),
        holder: Some(team.holder.clone()),
        session: team.holder_session.clone(),
    };
    let mut rung = rung_json(&owner, "lead", interval);
    if let (Some(fields), Some(machine)) = (rung.as_object_mut(), machine) {
        fields.insert("machine".into(), json!(machine));
    }
    rung
}

/// Whether the rung sits on another machine, where this one can neither
/// wake it nor read its beat.
#[allow(clippy::indexing_slicing)]
pub(crate) fn rung_elsewhere(rung: &Value) -> bool {
    rung["machine"]
        .as_str()
        .is_some_and(|m| m != crate::claims::machine_id())
}

/// Where a merge question goes. It reaches the user with the ladder or
/// auto-merge off, on a machine with no lead chain, under a hold the user set,
/// or when a lead names a user-only reason.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum MergeRoute {
    /// It sits on this lead rung. A rung with no holder waits for a lead.
    Lead(Value),
    /// The asker is the top lead: the merge is theirs to run.
    Own,
    /// The user's board, as any other question.
    User,
}

/// The route of a merge question asked from `session` on `node`.
pub(crate) fn merge_route(
    home: &crate::paths::AgentsHome,
    cwd: &Path,
    node: Option<&str>,
    session: Option<&str>,
    why_user: &str,
    pr: u64,
) -> MergeRoute {
    // With auto-merge off, or unreadable, the merge is the user's own act. A
    // removed worktree reads its repo's config from the nearest directory left.
    let repo = cwd.ancestors().find(|dir| dir.is_dir()).unwrap_or(cwd);
    if !ladder_on(repo)
        || !crate::agents_config::auto_merge_enabled(repo)
        || users_hold(repo, node, pr, &crate::graph_get::default_graph_path())
    {
        return MergeRoute::User;
    }
    let now = chrono::Utc::now().timestamp();
    let chain = has_lead_chain(home) && !lead_gone_for_a_day(home, now);
    match world(home, cwd) {
        Ok(w) => {
            let reach = crate::remote_leads::read(home, session, w.now);
            merge_route_in(&w, cwd, node, session, why_user, &reach, chain)
        }
        Err(e) if chain => {
            eprintln!("question ladder: the merge question waits for a lead: {e}");
            MergeRoute::Lead(waiting_rung(cwd))
        }
        Err(_) => MergeRoute::User,
    }
}

/// Whether the user holds this merge, so only they lift it: the node's
/// `dispatch_hold`, or the live `pr-hold` of the PR.
pub(crate) fn users_hold(cwd: &Path, node: Option<&str>, pr: u64, graph: &Path) -> bool {
    use crate::pr_admission::{live_hold, HoldSetter};
    node.is_some_and(|node| crate::question_intake::holds_set_by_user(node, graph))
        || crate::finalize::repo_identity_from_git_remote(cwd)
            .and_then(|repo| live_hold(cwd, repo.split_once('/')?.1, pr))
            .is_some_and(|hold| hold.setter == HoldSetter::User)
}

/// Whether this machine names a lead at all, live or not. A registry that does
/// not read counts as yes: the row then waits and never reaches the user.
pub(crate) fn has_lead_chain(home: &crate::paths::AgentsHome) -> bool {
    crate::state::load_registry(&home.registry_json()).map_or(true, |registry| {
        registry.entries.iter().any(|row| {
            row.role_scope
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
        })
    })
}

/// How long every lead of this machine must be gone before its merge
/// questions go back to the user.
const LEAD_GONE_SECS: i64 = 24 * 3600;

/// Whether this machine names leads, none is live, and the newest sign of
/// any of them is over a day old. A registry that does not read answers no.
pub(crate) fn lead_gone_for_a_day(home: &crate::paths::AgentsHome, now: i64) -> bool {
    let path = home.registry_json();
    let Ok(registry) = crate::state::load_registry(&path) else {
        return false;
    };
    if crate::territory::live_teams(&path).map_or(true, |teams| !teams.is_empty()) {
        return false;
    }
    let journals = crate::tick_ledger::journals(home);
    let parsed = |ts: &str| crate::event_store::parse_rfc3339_ms(ts).map(|ms| ms / 1000);
    let newest = registry
        .entries
        .iter()
        .filter_map(|row| {
            let scope = row.role_scope.as_deref().filter(|s| !s.trim().is_empty())?;
            let beat = crate::lead_history::previous_beat(
                &journals,
                &crate::territory::canonical_scope(scope),
                row.harness_session_id.as_deref(),
                true,
            )
            .ok()
            .flatten()
            .and_then(|r| r.pointer("/ts").and_then(Value::as_str).and_then(parsed));
            [
                beat,
                row.last_message_at.as_deref().and_then(parsed),
                parsed(&row.created_at),
            ]
            .into_iter()
            .flatten()
            .max()
        })
        .max();
    newest.is_some_and(|seen| now - seen > LEAD_GONE_SECS)
}

/// Whether a row on another machine's rung stays there: its holder is still
/// published, or the map does not read and the row moved within the last day.
/// One missed bus pass moves nothing.
#[allow(clippy::indexing_slicing)]
pub(crate) fn held_far(home: &crate::paths::AgentsHome, data: &Value, now: i64) -> bool {
    if !rung_elsewhere(&data["rung"]) {
        return false;
    }
    match crate::remote_leads::published(home, now) {
        Some(leads) => holder(data).is_some_and(|session| {
            leads
                .iter()
                .any(|l| l.team.holder_session.as_deref() == Some(session))
        }),
        None => data["ts"]
            .as_str()
            .and_then(crate::event_store::parse_rfc3339_ms)
            .is_some_and(|ms| now - ms / 1000 <= LEAD_GONE_SECS),
    }
}

/// [`merge_route`] over a world the caller read. `chain` is whether this
/// machine has a lead that was live in the last day; a lead on another
/// machine takes the row either way.
pub(crate) fn merge_route_in(
    w: &World,
    cwd: &Path,
    node: Option<&str>,
    session: Option<&str>,
    why_user: &str,
    reach: &Reach,
    chain: bool,
) -> MergeRoute {
    use crate::owner_ladder::{resolve, Ask, Rung};
    let interval = crate::lead_verdict_inputs::checkin_interval_secs(cwd);
    let rules = rules_for(cwd).unwrap_or_default();
    if let Some(asker) = session.filter(|s| {
        w.teams
            .iter()
            .any(|t| t.holder_session.as_deref() == Some(*s))
    }) {
        // A lead says why only the user can lift it, such as a permission
        // check that refused its worker. A merge is not irreversible here.
        if class_word(why_user).is_some_and(|c| c != "irreversible" && rules.user_only(c)) {
            return MergeRoute::User;
        }
        return match place_leads_ask(node, asker, Some("gate-override"), &rules, w, interval) {
            Some(rung) => MergeRoute::Lead(rung),
            None => MergeRoute::Own,
        };
    }
    if let Some(rung) = reach_rung(w, reach, node, session, interval) {
        return MergeRoute::Lead(rung);
    }
    if !chain {
        return MergeRoute::User;
    }
    let owner = resolve(
        &Ask {
            node,
            from_session: session,
            start: Rung::NodeLead,
        },
        w,
    );
    if owner.rung != Rung::User && owner.session.is_some() {
        let level = match owner.rung {
            Rung::NodeLead => "lead",
            Rung::HigherUp => "higher",
            _ => "least_loaded",
        };
        return MergeRoute::Lead(rung_json(&owner, level, interval));
    }
    // No node lead and no beating lead: the top lead holds it.
    let top = w
        .teams
        .iter()
        .filter(|t| t.holder_session.is_some() && t.holder_session.as_deref() != session)
        .min_by_key(|t| t.level);
    match top {
        Some(team) => {
            let owner = Owner {
                rung: Rung::HigherUp,
                scope: Some(team.scope.clone()),
                holder: Some(team.holder.clone()),
                session: team.holder_session.clone(),
            };
            MergeRoute::Lead(rung_json(&owner, "higher", interval))
        }
        None => MergeRoute::Lead(waiting_rung(cwd)),
    }
}

/// A lead rung nobody holds yet. The daemon places it on the next live lead.
fn waiting_rung(cwd: &Path) -> Value {
    let owner = Owner {
        rung: crate::owner_ladder::Rung::HigherUp,
        scope: None,
        holder: None,
        session: None,
    };
    let interval = crate::lead_verdict_inputs::checkin_interval_secs(cwd);
    rung_json(&owner, "lead", interval)
}

fn place_leads_ask(
    node: Option<&str>,
    asker: &str,
    class: Option<&str>,
    rules: &Rules,
    w: &World,
    interval: i64,
) -> Option<Value> {
    if class.is_none_or(|c| rules.user_only(c)) {
        return None;
    }
    let held = Held {
        node,
        holder: asker,
        scope: None,
        skip: &[],
    };
    match climb(&held, w) {
        Climb::Up(owner) => Some(rung_json(&owner, "higher", interval)),
        _ => None,
    }
}

/// What one held row tells its holder: the question, the answer command and
/// where it goes when nobody answers.
fn holder_note(qid: &str, node: Option<&str>, question: &str) -> String {
    let node = node.unwrap_or("<node>");
    let shown = crate::numbers::display(qid);
    format!(
        "{shown} sits with you: {}\n\nAnswer it \
         with `fno inbox outstanding clear {shown} --answer \"<ruling>\" --authority role`. \
         If only a rung above you can rule it, climb it: `fno inbox outstanding climb {shown} \
         --evidence \"<what you checked>\"`. Unanswered at your next beat, it moves one \
         lead up. Only a class the user alone rules ends on the user's board. Node: {node}.",
        question.chars().take(600).collect::<String>(),
    )
}

/// The one wake a rung holder gets for a question placed on it.
pub fn wake_holder(rung: &Value, qid: &str, node: Option<&str>, question: &str) {
    let Some(sid) = rung.get("holder_session").and_then(Value::as_str) else {
        return;
    };
    // The holder's own machine wakes it when the copy lands there.
    if rung_elsewhere(rung) {
        return;
    }
    wake_session(sid, &holder_note(qid, node, question));
}

fn wake_session(sid: &str, note: &str) {
    let runner: crate::burn_watch::Runner = &mut crate::burn_watch::run_command;
    let text = format!("fno/questions: {note}");
    // A lost wake is not an error here: the row keeps its rung, and the
    // sweep climbs it at the next beat.
    let _ = crate::burn_watch::wake_with_text(sid, false, &text, "fno/questions", runner);
}

/// Whether a question row shows on the user's board at `now`: a row with no
/// rung (asked before the ladder, or under `route = "direct"`), or a row at
/// the user rung. A lead's row shows too once two check-in intervals and the
/// grace pass with no climb: the sweep refreshes a row well inside that, so
/// a daemon that stopped never hides a question. A machine blocker offers the
/// user nothing to pick, so it is never theirs: with no rung it waits for a
/// lead.
pub fn on_board(data: &Value, ts: &str, now_secs: i64) -> bool {
    if machine_blocker(data) {
        return false;
    }
    match data.pointer("/rung/level").and_then(Value::as_str) {
        None | Some("user") => true,
        // A merge question below the user rung never shows there, however old.
        Some(_) if crate::merge_ask::stamped(data) => false,
        Some(_) => crate::event_store::parse_rfc3339_ms(ts)
            .is_none_or(|ms| ms / 1000 + 2 * beat_secs(data) + BEAT_GRACE_SECS <= now_secs),
    }
}

/// Whether a recorded rung sits at the user rung right now: no rung, or a
/// user-level one. The ask-time notification leg matches [`on_board`]'s
/// level arm, so the toast fires exactly when the row is already the
/// user's to answer; a lead-rung row wakes its holder instead.
pub fn rung_is_user(rung: Option<&Value>) -> bool {
    matches!(
        rung.and_then(|r| r.get("level")).and_then(Value::as_str),
        None | Some("user")
    )
}

/// The phone-sized push body a user-board question carries: question
/// number, the decision it asks about (subject, else the first question
/// line), and the recommended option, capped for the phone. The relay hook
/// turns the printed line into one PushNotification from this session.
pub(crate) fn push_payload(
    qid: &str,
    question: &str,
    subject: Option<&str>,
    options: &[String],
) -> String {
    let decision = subject
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            question
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or_default()
                .to_string()
        });
    // The push names the question by its sequential number; the hash
    // stays an input form only.
    let shown = crate::numbers::display(qid);
    let mut body = format!("Question {shown}: {decision}");
    if let Some(option) = options.iter().map(|s| s.trim()).find(|s| !s.is_empty()) {
        body.push_str(" - pick: ");
        body.push_str(option);
    }
    body.chars().take(200).collect()
}

/// The machine line the Claude relay hook parses off stdout: one tab
/// separates the shown id from the body. Both user-board emitters (ask,
/// climb) print it, and nothing else does. The id field carries the
/// sequential number: the hook dedups on it and reads it back into the
/// `outstanding clear` command it hands the user.
pub(crate) fn push_line(qid: &str, payload: &str) -> String {
    format!("claude-push: {}\t{payload}", crate::numbers::display(qid))
}

/// Whether only the user rules this row: `class` or `why_user` names a class
/// in `questions.rules.deny`, a row with neither word reads its `why_user`
/// prose, and a gate override about a hold the user set is the user's. A
/// worker's permission ask holds its call for the user, so it is theirs too.
/// A machine blocker is a lead's: a hold the user set files as choices.
pub(crate) fn needs_user(data: &Value, rules: &Rules) -> bool {
    if machine_blocker(data) || crate::merge_ask::stamped(data) {
        return false;
    }
    if crate::needs::live_request(data) {
        return true;
    }
    let text = |key: &str| data.pointer(key).and_then(Value::as_str);
    let mut classes = ["/class", "/why_user"]
        .into_iter()
        .filter_map(|key| text(key).and_then(class_word))
        .peekable();
    if classes.peek().is_none() {
        let why = text("/why_user").unwrap_or("");
        return crate::escalation::why_user_is_user_only(why, rules);
    }
    classes.any(|class| rules.user_only(class))
        || (text("/class") == Some("gate-override")
            && text("/node").is_some_and(|node| {
                crate::question_intake::holds_set_by_user(
                    node,
                    &crate::graph_get::default_graph_path(),
                )
            }))
}

/// [`needs_user`] under the rules of the row's own directory.
#[allow(clippy::indexing_slicing)]
pub(crate) fn needs_user_here(data: &Value) -> bool {
    let cwd = Path::new(data["cwd"].as_str().unwrap_or(""));
    needs_user(data, &rules_for(cwd).unwrap_or_default())
}

/// What happens to a row its holder did not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// Not due yet.
    Wait,
    /// It moves to this rung, or to the user's board.
    Move(Option<Value>),
    /// The top lead keeps it and hears it again.
    Again,
}

/// One held row against the world, pure: due or not, and the next rung.
fn step(
    data: &Value,
    arrived: i64,
    beat: HolderBeat,
    w: &World,
    user_only: bool,
    now: i64,
) -> Step {
    let interval = beat_secs(data);
    let Some(session) = holder(data).filter(|_| unanswered(arrived, beat, interval, now)) else {
        return Step::Wait;
    };
    let skip = skipped(data);
    let held = Held {
        node: data["node"].as_str(),
        holder: session,
        scope: data.pointer("/rung/scope").and_then(Value::as_str),
        skip: &skip,
    };
    match climb(&held, w) {
        Climb::Successor(owner) => {
            let level = data
                .pointer("/rung/level")
                .and_then(Value::as_str)
                .unwrap_or("lead");
            Step::Move(Some(rung_json(&owner, level, interval)))
        }
        Climb::Up(owner) => Step::Move(Some(rung_json(&owner, "higher", interval))),
        Climb::Stay if user_only => Step::Move(None),
        Climb::Stay => Step::Again,
        // It keeps its rung, and the next live lead takes it.
        Climb::User if machine_blocker(data) || crate::merge_ask::stamped(data) => Step::Wait,
        // A handoff leaves a moment with no live lead, so the user hears it
        // only after the whole clock.
        Climb::User if !unanswered(arrived, HolderBeat::Live(None), interval, now) => Step::Wait,
        Climb::User => Step::Move(None),
    }
}

/// The sessions a row never returns to: its asker and the rungs it left.
fn skipped(data: &Value) -> Vec<&str> {
    data["via"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|hop| hop["holder_session"].as_str())
        .chain(data["session_id"].as_str())
        .collect()
}

/// The holder's beat record: the newest check-in row the lead's own command
/// wrote. A hook row says a beat was missed, so it never counts as one.
pub(crate) fn holder_beat(
    teams: &[crate::territory::Team],
    session: &str,
    journals: &[PathBuf],
) -> HolderBeat {
    let Some(team) = teams
        .iter()
        .find(|t| t.holder_session.as_deref() == Some(session))
    else {
        return HolderBeat::Gone;
    };
    // An unreadable journal reads as no beat: the interval cap still climbs.
    let beat = crate::lead_history::previous_beat(journals, &team.scope, Some(session), true)
        .ok()
        .flatten()
        .and_then(|row| {
            row.pointer("/ts")
                .and_then(Value::as_str)
                .and_then(crate::event_store::parse_rfc3339_ms)
        })
        .map(|ms| ms / 1000);
    HolderBeat::Live(beat)
}

/// An open row below the user rung whose holder let its clock pass.
struct Due<'a> {
    qid: &'a str,
    row: &'a Value,
    arrived: i64,
    beat: HolderBeat,
}

/// The open machine blockers of this machine that no lead holds, because none
/// was live when they were filed.
fn unplaced<'a>(
    asked: &'a serde_json::Map<String, Value>,
    closed: &std::collections::HashSet<String>,
) -> Vec<(&'a str, &'a Value)> {
    let here = crate::claims::machine_id();
    asked
        .iter()
        .filter(|(qid, row)| {
            let data = &row["data"];
            !closed.contains(*qid)
                && (machine_blocker(data) || crate::merge_ask::stamped(data))
                && holder(data).is_none()
                && data["origin_machine"].as_str().is_none_or(|m| m == here)
        })
        .map(|(qid, row)| (qid.as_str(), row))
        .collect()
}

/// How many worker blockers in the question store wait for a lead to be live.
pub(crate) fn blockers_with_no_lead(index: &Path) -> usize {
    let (asked, closed) = crate::question_intake::question_rows(index);
    unplaced(&asked, &closed)
        .iter()
        .filter(|(_, row)| machine_blocker(&row["data"]))
        .count()
}

/// The open merge questions no live lead holds, by number. They show on no
/// board, so the outstanding listing counts them.
#[allow(clippy::indexing_slicing)]
pub(crate) fn merge_asks_with_no_lead(index: &Path) -> Vec<String> {
    let (asked, closed) = crate::question_intake::question_rows(index);
    let here = crate::claims::machine_id();
    let waiting: Vec<(&str, Option<&str>)> = asked
        .iter()
        .filter_map(|(qid, row)| {
            let data = row.pointer("/data")?;
            // Another machine's held row is not ours to judge: its lead is
            // not in this registry.
            let elsewhere = data["origin_machine"].as_str().is_some_and(|m| m != here);
            (!closed.contains(qid)
                && crate::merge_ask::stamped(data)
                && !(elsewhere && holder(data).is_some())
                && !(holder(data).is_some() && rung_elsewhere(&data["rung"])))
            .then(|| (qid.as_str(), holder(data)))
        })
        .collect();
    if waiting.is_empty() {
        return Vec::new();
    }
    let live = crate::paths::AgentsHome::from_env_opt()
        .and_then(|home| crate::territory::live_teams(&home.registry_json()).ok())
        .unwrap_or_default();
    let mut out: Vec<String> = waiting
        .into_iter()
        .filter(|(_, holder)| {
            !holder.is_some_and(|sid| {
                live.iter()
                    .any(|team| team.holder_session.as_deref() == Some(sid))
            })
        })
        .map(|(qid, _)| crate::numbers::display(qid))
        .collect();
    out.sort();
    out
}

/// The rows of this machine that are due. A copy another machine asked
/// climbs on that machine.
#[allow(clippy::indexing_slicing)]
fn due_rows<'a>(
    asked: &'a serde_json::Map<String, Value>,
    closed: &std::collections::HashSet<String>,
    home: &crate::paths::AgentsHome,
    now: i64,
) -> Vec<Due<'a>> {
    let here = crate::claims::machine_id();
    let held: Vec<(&str, &Value, &str, i64)> = asked
        .iter()
        .filter(|(qid, _)| !closed.contains(*qid))
        .filter_map(|(qid, row)| {
            let data = &row["data"];
            if data["origin_machine"].as_str().is_some_and(|m| m != here) {
                return None;
            }
            let arrived = crate::event_store::parse_rfc3339_ms(row["ts"].as_str()?)? / 1000;
            Some((qid.as_str(), row, holder(data)?, arrived))
        })
        .filter(|(_, _, _, arrived)| now >= arrived + BEAT_GRACE_SECS)
        .collect();
    if held.is_empty() {
        return Vec::new();
    }
    let teams = match crate::territory::live_teams(&home.registry_json()) {
        Ok(teams) => teams,
        Err(e) => {
            eprintln!("question ladder: nothing climbs: {}", e.0);
            return Vec::new();
        }
    };
    let journals = crate::tick_ledger::journals(home);
    let mut beats: BTreeMap<&str, HolderBeat> = BTreeMap::new();
    let mut published = None;
    held.into_iter()
        .filter_map(|(qid, row, session, arrived)| {
            let beat = *beats.entry(session).or_insert_with(|| {
                if !rung_elsewhere(&row["data"]["rung"]) {
                    return holder_beat(&teams, session, &journals);
                }
                // Gone only when the map is read and no longer names it.
                let leads =
                    published.get_or_insert_with(|| crate::remote_leads::published(home, now));
                match leads {
                    Some(leads)
                        if !leads
                            .iter()
                            .any(|l| l.team.holder_session.as_deref() == Some(session)) =>
                    {
                        HolderBeat::Gone
                    }
                    _ => HolderBeat::Live(None),
                }
            });
            unanswered(arrived, beat, beat_secs(&row["data"]), now).then_some(Due {
                qid,
                row,
                arrived,
                beat,
            })
        })
        .collect()
}

/// The daemon's climb pass: every row its holder let past a beat moves one
/// lead up, stays with the top lead and wakes it again, or lands on the
/// user's board when only the user rules it. A machine blocker with no holder
/// goes to a lead as soon as one is live. One holder gets one wake that
/// carries all of its rows. An unreadable world moves nothing.
pub(crate) fn climb_unanswered(home: &crate::paths::AgentsHome, config_cwd: &Path, now: i64) {
    let read = || {
        world(home, config_cwd)
            .map_err(|e| eprintln!("question ladder: nothing climbs: {e}"))
            .ok()
    };
    climb_unanswered_with(home, now, &read, &mut wake_session);
}

/// The world and `wake` are injected so a test stages the leads and records
/// the wakes instead of sending them.
#[allow(clippy::indexing_slicing)]
fn climb_unanswered_with(
    home: &crate::paths::AgentsHome,
    now: i64,
    world: &dyn Fn() -> Option<World>,
    wake: &mut dyn FnMut(&str, &str),
) {
    let index = crate::provider_cap::questions_path(home);
    let (asked, closed) = crate::question_intake::question_rows(&index);
    let _pass = crate::remote_leads::one_pass();
    remind_unanswered_rulings(&index, now, wake);
    let due = due_rows(&asked, &closed, home, now);
    let waiting = unplaced(&asked, &closed);
    if due.is_empty() && waiting.is_empty() {
        return;
    }
    let Some(w) = world() else {
        return;
    };
    let ts = crate::loopcheck::now_rfc3339_utc();
    let mut moves: Vec<(&str, &Value, Value)> = Vec::new();
    for Due {
        qid,
        row,
        arrived,
        beat,
    } in due
    {
        let data = &row["data"];
        let cwd = Path::new(data["cwd"].as_str().unwrap_or(""));
        let user_only = needs_user(data, &rules_for(cwd).unwrap_or_default());
        let moved = match step(data, arrived, beat, &w, user_only, now) {
            Step::Wait => continue,
            Step::Move(next) => climbed(row, next, "no answer by the holder's next beat", &ts),
            Step::Again => {
                let mut same = row.clone();
                if let Some(fields) = same.as_object_mut() {
                    fields.insert("ts".into(), json!(ts));
                }
                same
            }
        };
        moves.push((qid, row, moved));
    }
    for (qid, row) in waiting {
        let data = &row["data"];
        let cwd = Path::new(data["cwd"].as_str().unwrap_or(""));
        let (node, asker) = (data["node"].as_str(), data["session_id"].as_str());
        let rung = if crate::merge_ask::stamped(data) {
            let reach = crate::remote_leads::read(home, asker, now);
            let chain = has_lead_chain(home) && !lead_gone_for_a_day(home, now);
            match merge_route_in(&w, cwd, node, asker, "", &reach, chain) {
                MergeRoute::Lead(rung) => Some(rung).filter(|r| !r["holder_session"].is_null()),
                _ => None,
            }
        } else {
            let reach = crate::remote_leads::read(home, asker, now);
            place_in(&w, cwd, node, asker, data["class"].as_str(), &reach)
        };
        if let Some(rung) = rung {
            let moved = climbed(row, Some(rung), "it had no lead, and one is live now", &ts);
            moves.push((qid, row, moved));
        }
    }
    let mut notes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (qid, row, moved) in moves {
        let data = &row["data"];
        if let Err(e) = crate::provider_cap::append_questions_row(&index, &moved) {
            eprintln!(
                "question ladder: {} did not climb: {e}",
                crate::numbers::display(qid)
            );
            continue;
        }
        let question = data["question"].as_str().unwrap_or("");
        match moved.pointer("/data").and_then(holder) {
            Some(session) => notes
                .entry(session.to_string())
                .or_default()
                .push(holder_note(qid, data["node"].as_str(), question)),
            None => {
                let title = format!("Question {}", crate::numbers::display(qid));
                let body: String = question.chars().take(200).collect();
                // The row is on the board either way; the toast only points
                // at it.
                if !crate::user_presence::away() {
                    let _ = crate::notify_dispatch::send_notification(&title, &body, qid);
                }
            }
        }
    }
    for (session, notes) in notes {
        wake(&session, &notes.join("\n\n---\n\n"));
    }
}

/// Tell a lead once that the asking machine has not closed the row its
/// ruling went to. This reads local rows only, so a silent bus shows too.
fn remind_unanswered_rulings(index: &Path, now: i64, wake: &mut dyn FnMut(&str, &str)) {
    for sent in crate::question_bus::rulings_waiting(index) {
        let cwd = std::env::current_dir().unwrap_or_default();
        let limit = crate::lead_verdict_inputs::checkin_interval_secs(&cwd);
        let Some(session) = sent
            .by_session
            .as_deref()
            .filter(|_| !sent.reminded && now - sent.sent_at > limit)
        else {
            continue;
        };
        let shown = crate::numbers::display(&sent.qid);
        wake(
            session,
            &format!(
                "your ruling on {shown} has not closed it on the asking machine. Read that \
                 machine, or answer the question there."
            ),
        );
        if let Err(e) = crate::question_bus::mark_relay(index, &sent.qid, "relay_unanswered") {
            eprintln!(
                "question ladder: the reminder for {shown} was not recorded: {}",
                e.0
            );
        }
    }
}

/// The climbed row: the same question with one `via` hop naming the rung it
/// left, at the next rung (or the user's). Pure, so the door stays testable.
pub fn climbed(row: &Value, next: Option<Value>, evidence: &str, ts: &str) -> Value {
    let mut row = row.clone();
    row["ts"] = json!(ts);
    let data = &mut row["data"];
    let mut hop = data.get("rung").cloned().unwrap_or_else(|| json!({}));
    hop["action"] = json!("climb");
    hop["evidence"] = json!(evidence.chars().take(2000).collect::<String>());
    hop["ts"] = json!(ts);
    let mut via = data["via"].as_array().cloned().unwrap_or_default();
    via.push(hop);
    data["via"] = json!(via);
    data["rung"] = next.unwrap_or_else(|| json!({"level": "user"}));
    row
}

/// The row the sweep writes when a closed node leaves a question with a live
/// PR: a [`climbed`] row whose hop says why, and which stops the next sweep.
pub fn moved_for_open_pr(row: &Value, next: Option<Value>, evidence: &str, ts: &str) -> Value {
    let mut row = climbed(row, next, evidence, ts);
    if let Some(hop) = row["data"]["via"].as_array_mut().and_then(|v| v.last_mut()) {
        hop["action"] = json!(crate::needs::OPEN_PR_HOP);
    }
    row
}

/// Why a holder's own climb moves nothing.
struct NoClimb(String);

/// The rung a holder climbs to by hand: the lead above, or the user
/// (`None`) when only the user rules the row or no live lead is left.
fn next_by_hand(
    home: &crate::paths::AgentsHome,
    cwd: &Path,
    data: &Value,
    holder: &str,
) -> Result<Option<Value>, NoClimb> {
    let w = world(home, cwd).map_err(NoClimb)?;
    let skip = skipped(data);
    let held = Held {
        node: data["node"].as_str(),
        holder,
        scope: None,
        skip: &skip,
    };
    match climb(&held, &w) {
        Climb::Successor(owner) | Climb::Up(owner) => {
            Ok(Some(rung_json(&owner, "higher", beat_secs(data))))
        }
        Climb::Stay if !needs_user(data, &rules_for(cwd).unwrap_or_default()) => Err(NoClimb(
            "you are the top lead, and only the user's own classes go past you; answer it at \
             this rung"
                .to_string(),
        )),
        Climb::User if crate::merge_ask::stamped(data) => Err(NoClimb(
            "a merge is the team's and never climbs to the user; merge it when it is green, \
             or a lead asks the user with why_user naming what only they can lift"
                .to_string(),
        )),
        Climb::User if machine_blocker(data) => Err(NoClimb(
            "no lead above you is live, and a worker blocker never goes to the user's board; \
             answer it, or ask the user with a question file that states the choices"
                .to_string(),
        )),
        Climb::Stay | Climb::User => Ok(None),
    }
}

/// The row just became the user's to answer and no toast fires on the climb
/// path, so hand the climbing session its mobile push line, unless the user is
/// away.
fn hand_to_user(qid: &str, data: &Value) {
    if let Some(line) = crate::user_presence::held_here() {
        eprintln!("{line}");
        return;
    }
    let subject = data.get("subject").and_then(Value::as_str);
    let payload = push_payload(qid, data["question"].as_str().unwrap_or(""), subject, &[]);
    println!("{}", push_line(qid, &payload));
}

/// `fno inbox outstanding climb <qid> --evidence "<what this rung checked>"`:
/// the rung holder moves the question up one rung, or onto the user's board.
pub fn run_climb(args: &[String]) -> i32 {
    const USAGE: &str =
        "usage: fno inbox outstanding climb <qid> --evidence \"<what this rung checked>\"";
    let (qid, evidence) = match args {
        [q, flag, e] | [flag, e, q] if flag == "--evidence" => (q.clone(), e.trim().to_string()),
        _ => {
            eprintln!("outstanding: {USAGE}");
            return 2;
        }
    };
    if evidence.is_empty() {
        eprintln!("outstanding: climb needs --evidence naming what this rung checked\n{USAGE}");
        return 2;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let home = crate::paths::AgentsHome::from_env();
    let session = crate::outstanding::session_id(&cwd).unwrap_or_default();
    let index = crate::provider_cap::questions_path(&home);
    let (asked, closed) = crate::question_intake::question_rows(&index);
    // The wake mail names the short number; a number token resolves the
    // same way the clear door resolves it.
    let qid = if asked.contains_key(&qid) || closed.contains(&qid) {
        qid
    } else {
        crate::numbers::resolve_with_pull('q', &qid).unwrap_or(qid)
    };
    let refuse = |line: String| {
        eprintln!("outstanding: refused: {line}. Nothing was moved.");
        3
    };
    if closed.contains(&qid) {
        return refuse(format!(
            "{} is already closed",
            crate::numbers::display(&qid)
        ));
    }
    let Some(row) = asked.get(&qid) else {
        return refuse(format!(
            "{} is not a question id this machine knows",
            crate::numbers::display(&qid)
        ));
    };
    let data = &row["data"];
    let shown = crate::numbers::display(&qid);
    if crate::question_bus::peer_origin(row).is_some() {
        return refuse(format!(
            "{shown} was asked on another machine and climbs there. Answer it with `fno inbox \
             outstanding clear {shown} --answer \"<ruling>\" --authority role`, or ask the user a \
             question of your own on the same node and close this one with `fno inbox outstanding \
             clear {shown} --duplicate-of <that number>`"
        ));
    }
    let Some(holder) = holder(data) else {
        return refuse(format!("{shown} is already on the user's board"));
    };
    if holder != session {
        let name = data["rung"]["holder_name"].as_str().unwrap_or(holder);
        return refuse(format!(
            "{shown} sits with {name}; only the rung holder climbs it"
        ));
    }
    let node = data.get("node").and_then(Value::as_str);
    let next = match next_by_hand(&home, &cwd, data, holder) {
        Ok(next) => next,
        Err(NoClimb(why)) => return refuse(format!("{shown}: {why}")),
    };
    if next.is_none()
        && data
            .pointer("/context/tried")
            .and_then(Value::as_str)
            .is_none_or(|t| t.trim().is_empty())
    {
        return refuse(format!(
            "{shown} has no `## Tried` section, and the user's board needs it. Answer it \
             at this rung, or let the beat clock put it on the board marked not ready"
        ));
    }
    let row = climbed(
        row,
        next.clone(),
        &evidence,
        &crate::loopcheck::now_rfc3339_utc(),
    );
    let journal = crate::paths::events_path(&cwd);
    if let Err((_, e)) = crate::question_intake::append_question_event(&row, &journal, &index) {
        eprintln!("{e}");
        return 1;
    }
    let to = next.as_ref().map_or("the user's board", |rung| {
        wake_holder(rung, &qid, node, data["question"].as_str().unwrap_or(""));
        rung["holder_name"].as_str().unwrap_or("the next lead")
    });
    if next.is_none() {
        hand_to_user(&qid, &data);
    }
    println!("{} climbed to {to}", crate::numbers::display(&qid));
    0
}

/// The session holding a ladder row below the user rung.
pub fn holder(data: &Value) -> Option<&str> {
    (data["rung"]["level"].as_str() != Some("user"))
        .then(|| data["rung"]["holder_session"].as_str())
        .flatten()
}

/// [`on_board`] over a whole `operator_question` envelope, at the wall clock.
pub fn envelope_on_board(v: &Value) -> bool {
    on_board(
        v.get("data").unwrap_or(&Value::Null),
        v.get("ts").and_then(Value::as_str).unwrap_or(""),
        chrono::Utc::now().timestamp(),
    )
}

/// A blocker a session or the daemon raises: a question row a lead rules. It
/// has a rung, so it climbs and wakes its holder, and it has an answer, so a
/// park on it ends. A `help_route` row has neither: a read retires it.
pub(crate) struct Blocker<'a> {
    /// The node it stops. With none, the least-loaded lead gets the row.
    pub node: Option<&'a str>,
    /// One open row per node and key; a second raise returns the first row.
    /// With no node the key alone tells two rows apart.
    pub key: &'a str,
    /// What is blocked and by what, in one line.
    pub what: &'a str,
    /// Why it blocks, with how long it has held.
    pub because: &'a str,
    /// The one act that clears it.
    pub unblock: &'a str,
    /// What was read before the raise.
    pub tried: &'a str,
    /// The goal behind it.
    pub why: &'a str,
    /// The hold in words, when only the user ends it. The row then states
    /// both choices and goes to the user's board.
    pub user_hold: Option<&'a str>,
}

/// Why a raise landed no row.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RaiseError {
    /// The question file could not be written.
    #[error("the question file was not written: {0}")]
    File(std::io::Error),
    /// The ask door refused or never ran.
    #[error("the ask door exited {code}: {detail}")]
    Refused { code: i32, detail: String },
    /// The door answered with no number this machine resolves, so nothing
    /// can park on the row.
    #[error("the ask door answered {0:?}, no known id")]
    NoId(String),
    /// A question with a choice names a node, and none is open.
    #[error("no open node to name in the question")]
    NoNode,
}

/// Raise `blocker` to the lead of its node and return the question id. The
/// ask runs as a child `fno` through `run`, so a stop gate's own stdout stays
/// its decision.
pub(crate) fn raise_blocker(
    cwd: &Path,
    blocker: &Blocker,
    run: crate::burn_watch::Runner,
) -> Result<String, RaiseError> {
    let text = match blocker.user_hold {
        Some(hold) => user_hold_file(blocker, hold),
        None => blocker_file(blocker),
    };
    raise_card(cwd, blocker, &text, run)
}

/// [`raise_blocker`] with a question file of the caller's. A file with options
/// goes to the user's board.
pub(crate) fn raise_card(
    cwd: &Path,
    blocker: &Blocker,
    text: &str,
    run: crate::burn_watch::Runner,
) -> Result<String, RaiseError> {
    use std::io::Write;
    let subject = format!("{BLOCKER_SUBJECT}{}", blocker.key);
    // One hold of the user's stops many workers, and one card asks about it.
    let named = blocker.node.filter(|node| !node.is_empty());
    let node = named.filter(|_| blocker.user_hold.is_none());
    if let Some(open) = open_blocker(node, blocker.key) {
        return Ok(open);
    }
    let mut file = tempfile::NamedTempFile::new().map_err(RaiseError::File)?;
    file.write_all(text.as_bytes()).map_err(RaiseError::File)?;
    let path = file.path().to_string_lossy();
    let mut argv: Vec<String> = [
        "fno",
        "inbox",
        "outstanding",
        "ask",
        "--question-file",
        &*path,
        "--subject",
        subject.as_str(),
        "--ask",
        blocker.unblock,
        "--audience",
        "internal",
        "--why",
        blocker.why,
    ]
    .iter()
    .map(|arg| (*arg).to_string())
    .collect();
    if let Some(named) = named {
        argv.extend(["--node".to_string(), named.to_string()]);
    }
    // A worktree can be gone before its session is; the ask names its node, so
    // it needs no directory of its own.
    let dir = if cwd.is_dir() { cwd } else { Path::new("") };
    let (code, stdout, stderr) = run(&argv, &dir.to_string_lossy());
    if code != 0 {
        // Two raises can race; the loser's dedup refusal names the same row.
        return open_blocker(node, blocker.key).ok_or(RaiseError::Refused {
            code,
            detail: stderr.trim().to_string(),
        });
    }
    let shown = stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("claude-push:"))
        .unwrap_or("");
    crate::numbers::resolve_with_pull('q', shown).ok_or_else(|| RaiseError::NoId(shown.to_string()))
}

fn blocker_file(b: &Blocker) -> String {
    format!(
        "---\nclass: gate-override\n---\n\n{}\n\n## Blocked because\n{}\n\n\
         ## Not thought through\nWhether the holder already acted outside the records this read.\n\n\
         ## Tried\n{}\n",
        b.what, b.because, b.tried
    )
}

/// A card about the user's own hold. It names no deadline, so the intake puts
/// it on the user's board and not on a lead's rung.
fn user_hold_file(b: &Blocker, hold: &str) -> String {
    let lift = format!("Lift {hold}");
    let keep = format!("Keep {hold}");
    crate::outstanding_cmds::question_file_text(crate::outstanding_cmds::QuestionFile {
        question: &format!("{} Only you can lift {hold}. Does it end now?", b.what),
        options: &[
            (
                lift.as_str(),
                "the worker records your lift and goes on, under the usual merge gates.",
            ),
            (
                keep.as_str(),
                "the worker stays stopped, and nothing merges until you lift it.",
            ),
        ],
        blocked_because: b.because,
        rationale: "Only you can end this hold, so no worker and no lead does it for you.",
        downside: "A lift lets the change merge. A kept hold leaves it unmerged.",
        recommend: 2,
        recommend_why: "because no record here shows that the reason for the hold ended",
        not_thought_through: "Whether the reason for the hold has ended.",
        tried: b.tried,
        evidence: b.because,
        reversible: "no",
        meanwhile: "The worker keeps its claim and starts nothing else.",
    })
}

/// What a machine blocker's subject starts with.
pub(crate) const BLOCKER_SUBJECT: &str = "blocker:";

/// A worker blocker filed by [`raise_blocker`]. Options signal a real choice.
pub(crate) fn machine_blocker(data: &Value) -> bool {
    let has_options =
        !(data["options"].is_null() || data["options"].as_array().is_some_and(Vec::is_empty));
    is_machine_blocker(
        data["subject"].as_str(),
        data["class"].as_str().unwrap_or(""),
        has_options,
    )
}

/// [`machine_blocker`] for an ask that is not a row yet.
pub(crate) fn is_machine_blocker(subject: Option<&str>, class: &str, has_options: bool) -> bool {
    subject.is_some_and(|s| s.starts_with(BLOCKER_SUBJECT))
        && class == "gate-override"
        && !has_options
}

/// The ground a session closes its own repeat blocker on. No lead ruled it,
/// so the same wait can raise again.
const WAIT_OVER: &str = "the session's later stop no longer carries this wait";

/// Whether somebody settled a blocker on this key. On a node, that is an
/// answer or a close for a reason other than the end of the wait. With no
/// node, the key is a hold of the user's that stops many nodes, so one node's
/// close settles nothing and only an answer does.
pub(crate) fn blocker_answered(node: Option<&str>, key: &str) -> bool {
    let index = crate::provider_cap::questions_path(&crate::paths::AgentsHome::from_env());
    let (asked, closed) = crate::question_intake::question_rows(&index);
    let subject = format!("{BLOCKER_SUBJECT}{key}");
    let ours: Vec<&str> = asked
        .iter()
        .filter(|(qid, row)| {
            closed.contains(*qid)
                && (node.is_none() || row.pointer("/data/node").and_then(Value::as_str) == node)
                && row.pointer("/data/subject").and_then(Value::as_str) == Some(subject.as_str())
        })
        .map(|(qid, _)| qid.as_str())
        .collect();
    if ours.is_empty() {
        return false;
    }
    crate::event_store::journal_text(&index, &["operator_question_closed"])
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .any(|close| {
            let text = |path: &str| close.pointer(path).and_then(Value::as_str);
            text("/data/question_id").is_some_and(|qid| ours.contains(&qid))
                && match node {
                    Some(_) => {
                        !text("/data/reason").is_some_and(|reason| reason.contains(WAIT_OVER))
                    }
                    None => text("/data/answer").is_some_and(|answer| !answer.trim().is_empty()),
                }
        })
}

/// The open blockers, on `node` when one is given: question id and the key
/// after `blocker:`.
pub(crate) fn open_blockers(node: Option<&str>) -> Vec<(String, String)> {
    let index = crate::provider_cap::questions_path(&crate::paths::AgentsHome::from_env());
    let (asked, closed) = crate::question_intake::question_rows(&index);
    asked
        .iter()
        .filter(|(qid, _)| !closed.contains(*qid))
        .filter(|(_, row)| {
            node.is_none() || row.pointer("/data/node").and_then(Value::as_str) == node
        })
        .filter_map(|(qid, row)| {
            let subject = row.pointer("/data/subject").and_then(Value::as_str)?;
            Some((qid.clone(), subject.strip_prefix(BLOCKER_SUBJECT)?.into()))
        })
        .collect()
}

/// The open cards of this machine about the user's own holds: question id and
/// the key after `blocker:`.
pub(crate) fn open_hold_cards(home: &crate::paths::AgentsHome) -> Vec<(String, String)> {
    let index = crate::provider_cap::questions_path(home);
    let (asked, closed) = crate::question_intake::question_rows(&index);
    let here = crate::claims::machine_id();
    asked
        .iter()
        .filter(|(qid, row)| {
            let origin = row.pointer("/data/origin_machine").and_then(Value::as_str);
            !closed.contains(*qid) && origin.is_none_or(|m| m == here)
        })
        .filter_map(|(qid, row)| {
            let subject = row.pointer("/data/subject").and_then(Value::as_str)?;
            let key = subject.strip_prefix(BLOCKER_SUBJECT)?;
            (key.starts_with("hold-") || key.starts_with("freeze-"))
                .then(|| (qid.clone(), key.to_string()))
        })
        .collect()
}

/// Close a blocker whose wait is over, through the same door a person uses.
pub(crate) fn close_over_wait(qid: &str, cwd: &Path, run: crate::burn_watch::Runner) {
    let argv = [
        "fno",
        "inbox",
        "outstanding",
        "clear",
        qid,
        "--expired",
        "--evidence",
        WAIT_OVER,
    ]
    .map(str::to_string);
    let (code, _, stderr) = run(&argv, &cwd.to_string_lossy());
    if code != 0 {
        eprintln!(
            "question ladder: {} stays open after its wait ended: {}",
            crate::numbers::display(qid),
            stderr.trim()
        );
    }
}

/// The open row already raised on this key.
fn open_blocker(node: Option<&str>, key: &str) -> Option<String> {
    open_blockers(node)
        .into_iter()
        .find(|(_, open)| open == key)
        .map(|(qid, _)| qid)
}

#[cfg(test)]
#[path = "question_ladder_tests.rs"]
mod tests;
