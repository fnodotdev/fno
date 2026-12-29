//! The daemon records a bounded worker's own review and PR link.
//!
//! A bounded worker cannot write `trust/`, so it asks. The rule here: a
//! `broker` row rests only on facts a worker cannot write. Those are rows
//! already in `trust/`, GitHub's answer, and what this module computes. The
//! rest of a request is a claim, and a claim can only make the daemon refuse.
//!
//! The session id stays a claim. Codex threads share one process, so no check
//! tells one thread from another, and a row counts as self-review only.

use crate::pr_status_facts::GhProbe;
use crate::protocol::{ErrorCode, Request, Response, ResponsePayload};
use crate::trust_coverage::{is_github_repo, Known, Question};
use crate::trust_objects::{Diff, ObjectStore, ObjectsError};
use crate::trust_store::{Review, TrustError, TrustStore};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

pub(crate) const METHOD: &str = "agent.trust";
const MAX_REQUEST_BYTES: usize = 256 * 1024;
const MAX_ROWS_PER_DAY: i64 = 20;
/// Different questions about commits. Each move of the base branch is a new
/// one, and a busy one moves a hundred times a day.
const MAX_QUESTIONS_PER_DAY: usize = 200;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a head's diff answers again without git, and how many are held.
const HELD_FOR: Duration = Duration::from_secs(600);
const HELD_DIFFS: usize = 2;
/// A client's wait for a diff, for any other answer, and its tries while
/// another diff is built.
const DIFF_BUDGET: Duration = Duration::from_secs(150);
const ROW_BUDGET: Duration = Duration::from_secs(20);
const ASK_TRIES: u32 = 20;

/// What a bounded worker may ask for. No grant, ruling, waiver, coverage row
/// or retraction is on this list, so none can be asked for. `Covered` records
/// nothing that counts for a gate: it reads commits.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum Ask {
    /// The diff this session must read. `objects` is its git object folder.
    Diff {
        session: String,
        repo: String,
        branch: String,
        head: String,
        objects: PathBuf,
    },
    /// A fact about the caller's own commits against the repo's base branch.
    /// A client of an older build names no session and no branch.
    Covered {
        #[serde(default)]
        session: String,
        /// The branch the caller's checkout is on.
        #[serde(default)]
        branch: String,
        question: Question,
        objects: PathBuf,
    },
    Review {
        session: String,
        repo: String,
        branch: String,
        head: String,
        reviewer: String,
        /// False keeps the row a fail. True does not make it a pass.
        passed: bool,
        findings: Value,
    },
    Resolve {
        session: String,
        node: String,
        finding: String,
    },
    Link {
        session: String,
        node: String,
        url: String,
    },
}

/// What the daemon did. A request for a link or a resolve fills none of it.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Answer {
    /// The served diff in base64, and the commit it starts at.
    diff: String,
    base: String,
    /// The verdict the daemon recorded for a review.
    passed: Option<bool>,
    known: Option<Known>,
}

#[derive(Debug, thiserror::Error)]
pub enum AskError {
    #[error("the daemon gave no answer ({0})")]
    Down(#[from] std::io::Error),
    #[error("the daemon refused: {0}")]
    Refused(String),
    #[error("the daemon sent an answer this build cannot read")]
    Unreadable,
}

impl Ask {
    /// Ask the running daemon. It is never started for this.
    fn send(&self) -> Result<Answer, AskError> {
        self.send_until(None)
    }

    /// [`Ask::send`], for a caller that waits until `until` at most.
    fn send_until(&self, until: Option<Instant>) -> Result<Answer, AskError> {
        let home = crate::paths::AgentsHome::from_env();
        let params = serde_json::to_value(self).map_err(|_| AskError::Unreadable)?;
        let budget = match self {
            Self::Diff { .. } | Self::Covered { .. } => DIFF_BUDGET,
            _ => ROW_BUDGET,
        };
        const PAUSE: Duration = Duration::from_secs(3);
        let left = || {
            until.map_or(budget, |until| {
                budget.min(until.saturating_duration_since(Instant::now()))
            })
        };
        let mut tries = 0;
        loop {
            tries += 1;
            let answer = crate::client::blocking_ask(&home, METHOD, params.clone(), left())?;
            match answer.payload {
                ResponsePayload::Ok(value) => {
                    return serde_json::from_value(value).map_err(|_| AskError::Unreadable)
                }
                ResponsePayload::Err(e)
                    if e.code == ErrorCode::Busy && tries < ASK_TRIES && left() > PAUSE =>
                {
                    std::thread::sleep(PAUSE);
                }
                ResponsePayload::Err(e) => return Err(AskError::Refused(e.message)),
            }
        }
    }

    /// Record the row, or say on stderr why not and who can. The row in `db/`
    /// stands either way.
    pub fn record(&self) {
        match self.send() {
            Err(error) => self.say_unrecorded(&error),
            Ok(answer) if answer.passed == Some(false) => {
                if let Self::Review { passed: true, .. } = self {
                    eprintln!(
                        "trust: recorded as a fail: the findings hold a blocking one, or \
                         were cut short"
                    );
                }
            }
            Ok(_) => {}
        }
    }

    /// What the daemon read in its store.
    pub(crate) fn read_known(&self, until: Option<Instant>) -> Result<Known, AskError> {
        self.send_until(until)?.known.ok_or(AskError::Unreadable)
    }

    /// The bytes of the diff the daemon served and recorded a receipt for.
    pub fn read_diff(&self) -> Option<Vec<u8>> {
        let read = self.send().and_then(|answer| {
            STANDARD
                .decode(answer.diff)
                .map_err(|_| AskError::Unreadable)
        });
        read.inspect_err(|error| self.say_unrecorded(error)).ok()
    }

    fn say_unrecorded(&self, error: &AskError) {
        eprintln!(
            "trust: not recorded as trusted: {error}. Your lead can record it: {}",
            self.lead_step()
        );
    }

    /// What the lead runs, outside the sandbox, to record the row itself.
    fn lead_step(&self) -> String {
        match self {
            Self::Diff { head, .. } | Self::Review { head, .. } => format!(
                "in this checkout at {}, run `fno do review read`, review all of it, then \
                 `bash skills/review/scripts/emit-attestation.sh code-review --findings-file <file>`",
                head.get(..12).unwrap_or(head)
            ),
            Self::Covered { .. } => "in this checkout, run `fno do pr status`".to_string(),
            Self::Resolve { finding, .. } => {
                format!("check the fix, then `fno backlog note --resolve {finding}`")
            }
            Self::Link { url, .. } => {
                format!("`fno do pr bind-created --url {url} --repo <this checkout>`")
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum BrokerError {
    #[error("the daemon is building another review diff; ask again")]
    Busy,
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Store(#[from] TrustError),
    #[error(transparent)]
    Objects(#[from] ObjectsError),
}

fn refuse<T>(why: impl Into<String>) -> Result<T, BrokerError> {
    Err(BrokerError::Refused(why.into()))
}

/// The daemon's side of [`METHOD`]. `peer` is the process that connected.
pub(crate) fn handle(request: &Request, peer: Option<i32>) -> Response {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let Some(root) = crate::agents_config::state_dir(&cwd) else {
        return Response::err(request.id, ErrorCode::Internal, "no state root");
    };
    let broker = Broker {
        root: &root,
        remote: "https://",
        gh: &crate::pr_status_facts::RealGhProbe,
        proven: &|harness| proven_session(u32::try_from(peer?).ok()?, harness),
        is_project: &is_project,
    };
    match broker.answer(&request.params) {
        Ok(answer) => Response::ok(request.id, json!(answer)),
        Err(error) => {
            let code = match &error {
                BrokerError::Busy | BrokerError::Objects(ObjectsError::Busy) => ErrorCode::Busy,
                BrokerError::Refused(_) => ErrorCode::InvalidParams,
                BrokerError::Store(_) | BrokerError::Objects(_) => {
                    eprintln!("daemon: trust: {error}");
                    ErrorCode::Internal
                }
            };
            Response::err(request.id, code, error.to_string())
        }
    }
}

/// The part of GitHub's PR answer a link rests on.
#[derive(Deserialize)]
struct Pull {
    state: String,
    head: PullHead,
}

#[derive(Deserialize)]
struct PullHead {
    #[serde(rename = "ref")]
    branch: String,
    /// None when the fork was deleted.
    repo: Option<PullRepo>,
}

#[derive(Deserialize)]
struct PullRepo {
    full_name: String,
}

/// The finding record an attestation carries. The daemon judges each finding
/// again and does not read the record's own counts.
#[derive(Default, Deserialize)]
struct Findings {
    #[serde(default)]
    findings: Vec<Value>,
    #[serde(default)]
    findings_truncated: bool,
}

struct Broker<'a> {
    root: &'a Path,
    remote: &'a str,
    gh: &'a dyn GhProbe,
    /// The session the caller's process tree proves, for one harness.
    proven: &'a dyn Fn(&str) -> Option<String>,
    /// Whether a repository is one of the person's projects.
    is_project: &'a dyn Fn(&str) -> bool,
}

impl Broker<'_> {
    fn answer(&self, params: &Value) -> Result<Answer, BrokerError> {
        if params.to_string().len() > MAX_REQUEST_BYTES {
            return refuse(format!("the request is over {MAX_REQUEST_BYTES} bytes"));
        }
        let ask: Ask = serde_json::from_value(params.clone()).map_err(|error| {
            BrokerError::Refused(format!("the broker cannot take this: {error}"))
        })?;
        let store = TrustStore::open_at(self.root)?;
        match &ask {
            Ask::Diff {
                session,
                repo,
                branch,
                head,
                objects,
            } => {
                let subject = Subject::of(repo, branch, head, session)?;
                self.diff(&store, &subject, objects)
            }
            Ask::Covered {
                session,
                branch,
                question,
                objects,
            } => {
                if !question.is_plain() {
                    return refuse("the question does not name a GitHub repo and full commit ids");
                }
                let node = named_node(branch)?;
                self.admit(&store, &node, session, question.repo())?;
                check_object_folder(objects)?;
                count_question(self.root, &node, question)?;
                let _building = building()?;
                Ok(Answer {
                    known: Some(question.answer(self.root, self.remote, objects, None)?),
                    ..Default::default()
                })
            }
            Ask::Review {
                session,
                repo,
                branch,
                head,
                reviewer,
                passed,
                findings,
            } => {
                if reviewer.trim_start_matches('/') != "code-review" {
                    return refuse(format!(
                        "the broker records self-review only, not `{reviewer}`"
                    ));
                }
                let subject = Subject::of(repo, branch, head, session)?;
                self.review(&store, &subject, *passed, findings)
            }
            Ask::Resolve {
                session,
                node,
                finding,
            } => self.resolve(&store, session, node, finding),
            Ask::Link { session, node, url } => self.link(&store, session, node, url),
        }
    }

    /// The witness for a session the spawner bound to this node.
    fn witness(
        &self,
        store: &TrustStore,
        node: &str,
        session: &str,
    ) -> Result<&'static str, BrokerError> {
        let Some(harness) = store.spawned(node, session)? else {
            return refuse(format!(
                "no spawn record binds session {session} to {node}. A session that was not \
                 spawned to build this node has none"
            ));
        };
        match (self.proven)(&harness) {
            None => Ok("env_only"),
            Some(proven) if proven == session => Ok("process"),
            Some(_) => refuse("the calling process belongs to another session"),
        }
    }

    /// Whether the daemon answers this session about the commits of `repo`: it
    /// was spawned for the node, and the repository is one of the person's
    /// projects.
    fn admit(
        &self,
        store: &TrustStore,
        node: &str,
        session: &str,
        repo: &str,
    ) -> Result<(), BrokerError> {
        self.witness(store, node, session)?;
        if (self.is_project)(repo) {
            return Ok(());
        }
        refuse(format!(
            "{repo} is not a project in the person's fno config. They add its checkout under \
             work.workspaces in ~/.fno/config.toml, or with `fno config setup run`"
        ))
    }

    fn check_quota(&self, store: &TrustStore, node: &str) -> Result<(), BrokerError> {
        let day_ago = stamp(chrono::Utc::now() - chrono::Duration::hours(24));
        if store.brokered_since(node, &day_ago)? >= MAX_ROWS_PER_DAY {
            return refuse(format!(
                "{node} already has {MAX_ROWS_PER_DAY} broker rows in a day"
            ));
        }
        Ok(())
    }

    fn diff(
        &self,
        store: &TrustStore,
        subject: &Subject<'_>,
        objects: &Path,
    ) -> Result<Answer, BrokerError> {
        self.admit(store, &subject.node, subject.session, subject.repo)?;
        self.check_quota(store, &subject.node)?;
        check_object_folder(objects)?;
        let reviewed = store.reviewed_heads(&subject.row(""))?;
        let served = served_diff(self, subject, objects, reviewed)?;
        let sha = {
            use sha2::{Digest, Sha256};
            format!("{:x}", Sha256::digest(&served.bytes))
        };
        let id = format!(
            "broker:review_receipt:{}:{}:{sha}",
            subject.head, subject.session
        );
        let mut data = subject.data();
        data.insert("base".to_string(), json!(served.base));
        data.insert("diff_sha256".to_string(), json!(sha));
        self.write(store, subject, &id, "review_receipt", data)?;
        Ok(Answer {
            diff: STANDARD.encode(&served.bytes),
            base: served.base.clone(),
            ..Default::default()
        })
    }

    fn review(
        &self,
        store: &TrustStore,
        subject: &Subject<'_>,
        passed: bool,
        findings: &Value,
    ) -> Result<Answer, BrokerError> {
        let witness = self.witness(store, &subject.node, subject.session)?;
        self.check_quota(store, &subject.node)?;
        let Some(base) = store.served_base(&subject.row(""))? else {
            return refuse(
                "this session was not served this head's diff. Run `fno do review read`",
            );
        };
        let record: Option<Findings> = serde_json::from_value(findings.clone())
            .map_err(|error| BrokerError::Refused(format!("the findings record: {error}")))?;
        let record = record.unwrap_or_default();
        let blocked = record.findings_truncated
            || record
                .findings
                .iter()
                .any(crate::disposition_gate::gate_finding_blocks);
        let passed = passed && !blocked;
        let verdict = if passed { "pass" } else { "fail" };
        let mut data = subject.data();
        for (key, value) in [
            ("reviewer", json!("code-review")),
            ("verdict", json!(verdict)),
            ("attester_witness", json!(witness)),
            ("reviewer_context", json!("unknown")),
            ("execution_context", json!("inline")),
            ("reviewed_base_sha", json!(base)),
            ("reviewed_head_sha", json!(subject.head)),
            ("findings", findings.clone()),
        ] {
            data.insert(key.to_string(), value);
        }
        // A later round at one head is its own row, so the id is new.
        let id = crate::identity::mint_fno_id().map_err(BrokerError::Refused)?;
        self.write(
            store,
            subject,
            &format!("broker:{id}"),
            "review_attestation",
            data,
        )?;
        Ok(Answer {
            passed: Some(passed),
            ..Default::default()
        })
    }

    fn write(
        &self,
        store: &TrustStore,
        subject: &Subject<'_>,
        event_id: &str,
        kind: &str,
        data: Map<String, Value>,
    ) -> Result<(), BrokerError> {
        let envelope = json!({"ts": stamp(chrono::Utc::now()), "type": kind, "data": data});
        Ok(store.review(&subject.row(event_id), "broker", &envelope)?)
    }

    /// The row carries the caller's own node. A finding of another node stays
    /// open, because a reader matches the node too.
    fn resolve(
        &self,
        store: &TrustStore,
        session: &str,
        node: &str,
        finding: &str,
    ) -> Result<Answer, BrokerError> {
        let witness = self.witness(store, node, session)?;
        self.check_quota(store, node)?;
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
        if finding.is_empty() || finding.len() > 64 || !finding.chars().all(plain) {
            return refuse("that is not a finding id");
        }
        let id = format!("broker:finding_resolve:{node}:{finding}");
        let row = Review {
            event_id: &id,
            repo: None,
            node_id: Some(node),
            branch: None,
            head_sha: None,
            session_id: Some(session),
        };
        let envelope = json!({
            "ts": stamp(chrono::Utc::now()), "type": "finding_resolve", "data": {
                "finding_id": finding, "node_id": node,
                "attester_session_id": session, "attester_witness": witness,
            },
        });
        store.review(&row, "broker", &envelope)?;
        Ok(Answer::default())
    }

    fn link(
        &self,
        store: &TrustStore,
        session: &str,
        node: &str,
        url: &str,
    ) -> Result<Answer, BrokerError> {
        self.witness(store, node, session)?;
        use crate::backlog::pr_link::{pr_number_from_url, pr_url_from_slug, repo_slug_from_url};
        let (Some(slug), Some(number)) =
            (repo_slug_from_url(Some(url)), pr_number_from_url(Some(url)))
        else {
            return refuse("that is not a GitHub PR link");
        };
        let url = pr_url_from_slug(&slug, number);
        if store.linked_elsewhere(node, &url)? {
            return refuse(format!("{url} already belongs to another node"));
        }
        let args = ["api".to_string(), format!("repos/{slug}/pulls/{number}")];
        let pull: Pull = match self.gh.run_gh(self.root, &args) {
            Ok((true, body, _)) => serde_json::from_str(&body)
                .map_err(|error| BrokerError::Refused(format!("GitHub's PR answer: {error}")))?,
            Ok((false, _, why)) | Err(why) => {
                return refuse(format!("GitHub did not answer: {}", why.trim()))
            }
        };
        if pull.state != "open" {
            return refuse(format!("{url} is not open"));
        }
        // A fork can name its branch after any node.
        let own = pull
            .head
            .repo
            .is_some_and(|repo| repo.full_name.eq_ignore_ascii_case(&slug));
        if !own || branch_node(&pull.head.branch).as_deref() != Some(node) {
            return refuse(format!("{url} is not on a branch of {node}"));
        }
        let at = stamp(chrono::Utc::now());
        store.pr_link(node, &url, &at, Some("broker"), Some(session))?;
        Ok(Answer::default())
    }
}

/// What a review request is about. The node is the one its branch names.
struct Subject<'a> {
    repo: &'a str,
    branch: &'a str,
    head: &'a str,
    session: &'a str,
    node: String,
}

impl<'a> Subject<'a> {
    fn of(
        repo: &'a str,
        branch: &'a str,
        head: &'a str,
        session: &'a str,
    ) -> Result<Self, BrokerError> {
        if !is_github_repo(repo) {
            return refuse("the repo is not one on github.com");
        }
        if head.len() != 40 || !head.chars().all(|c| c.is_ascii_hexdigit()) {
            return refuse("the head is not a full commit id");
        }
        let node = named_node(branch)?;
        Ok(Self {
            repo,
            branch,
            head,
            session,
            node,
        })
    }

    fn row<'b>(&'b self, event_id: &'b str) -> Review<'b> {
        Review {
            event_id,
            repo: Some(self.repo),
            node_id: Some(&self.node),
            branch: Some(self.branch),
            head_sha: Some(self.head),
            session_id: Some(self.session),
        }
    }

    fn data(&self) -> Map<String, Value> {
        [
            ("repo", self.repo),
            ("node_id", self.node.as_str()),
            ("branch", self.branch),
            ("head_sha", self.head),
            ("attester_session_id", self.session),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), json!(value)))
        .collect()
    }
}

fn branch_node(branch: &str) -> Option<String> {
    crate::eval::correction_fold::node_from_branch(branch)
}

fn named_node(branch: &str) -> Result<String, BrokerError> {
    match branch_node(branch) {
        Some(node) => Ok(node),
        None => refuse(format!("the branch {branch:?} names no node")),
    }
}

/// Whether `repo` is the origin of a project in the person's config. A project
/// that is a linked worktree itself does not count: a file in that worktree says
/// which repository it is of. The read of an origin can start git, so it stops
/// at the first match.
fn is_project(repo: &str) -> bool {
    let mut projects = crate::agents_config::projects().into_iter();
    projects.any(|project| {
        let origin = || crate::finalize::repo_identity_from_git_remote(&project);
        project.join(".git").is_dir()
            && origin().is_some_and(|origin| origin.eq_ignore_ascii_case(repo))
    })
}

/// When each different question of a node was asked, by the state root.
type Asked = BTreeMap<(PathBuf, String), BTreeMap<String, Instant>>;
static ASKED: Mutex<Asked> = Mutex::new(BTreeMap::new());

/// Count a question of `node`, because it records no row that could be counted.
/// The same one again is free.
fn count_question(root: &Path, node: &str, question: &Question) -> Result<(), BrokerError> {
    let question = blake3::hash(json!(question).to_string().as_bytes());
    let question = question.to_hex().to_string();
    let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    for own in asked.values_mut() {
        own.retain(|_, at| at.elapsed() < DAY);
    }
    asked.retain(|_, own| !own.is_empty());
    let own = asked
        .entry((root.to_path_buf(), node.to_string()))
        .or_default();
    if own.len() >= MAX_QUESTIONS_PER_DAY && !own.contains_key(&question) {
        return refuse(format!(
            "{node} already asked {MAX_QUESTIONS_PER_DAY} questions in a day"
        ));
    }
    own.entry(question).or_insert_with(Instant::now);
    Ok(())
}

fn stamp(at: chrono::DateTime<chrono::Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The session the nearest harness process above the caller runs, when its
/// environment names one. Codex threads share a process, which names none.
fn proven_session(caller: u32, harness: &str) -> Option<String> {
    use crate::self_identity::{ancestor_env_marker, ancestry_table};
    let table = ancestry_table();
    let mut pid = caller;
    for _ in 0..25 {
        let row = table.get(&pid)?;
        let program = row.command.split_whitespace().next().unwrap_or_default();
        let name = program.rsplit('/').next().unwrap_or_default();
        if name.to_lowercase().contains(harness) {
            return crate::identity_markers::HARNESS_SESSION_MARKERS
                .iter()
                .filter(|(_, owner)| *owner == harness)
                .find_map(|(marker, _)| ancestor_env_marker(pid, marker));
        }
        pid = row.ppid;
    }
    None
}

type DiffKey = (PathBuf, String, String, Vec<String>);
struct Held {
    key: DiffKey,
    at: Instant,
    diff: Arc<Diff>,
}

static HELD: Mutex<VecDeque<Held>> = Mutex::new(VecDeque::new());
/// One fetch and one diff at a time, for the whole daemon.
static BUILDING: Mutex<()> = Mutex::new(());

fn building() -> Result<MutexGuard<'static, ()>, BrokerError> {
    match BUILDING.try_lock() {
        Ok(guard) => Ok(guard),
        Err(TryLockError::Poisoned(poisoned)) => Ok(poisoned.into_inner()),
        Err(TryLockError::WouldBlock) => Err(BrokerError::Busy),
    }
}

fn check_object_folder(objects: &Path) -> Result<(), BrokerError> {
    // A colon would name a second folder.
    let named = objects.to_str().is_some_and(|text| !text.contains(':'));
    if !named || !objects.is_absolute() || !objects.is_dir() {
        return refuse("the object folder is not one absolute folder");
    }
    Ok(())
}

fn held() -> MutexGuard<'static, VecDeque<Held>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

fn held_diff(key: &DiffKey) -> Option<Arc<Diff>> {
    let mut held = held();
    held.retain(|one| one.at.elapsed() < HELD_FOR);
    let found = held.iter().find(|one| one.key == *key)?;
    Some(Arc::clone(&found.diff))
}

fn served_diff(
    broker: &Broker<'_>,
    subject: &Subject<'_>,
    objects: &Path,
    reviewed: Vec<String>,
) -> Result<Arc<Diff>, BrokerError> {
    let key = (
        broker.root.to_path_buf(),
        subject.repo.to_string(),
        subject.head.to_string(),
        reviewed,
    );
    if let Some(diff) = held_diff(&key) {
        return Ok(diff);
    }
    let _building = building()?;
    let store = ObjectStore::open(broker.root, broker.remote, None)?;
    let diff = Arc::new(store.diff(subject.repo, objects, subject.head, &key.3)?);
    let mut held = held();
    held.truncate(HELD_DIFFS - 1);
    held.push_front(Held {
        key,
        at: Instant::now(),
        diff: Arc::clone(&diff),
    });
    Ok(diff)
}

#[cfg(test)]
#[path = "trust_broker_tests.rs"]
mod tests;
