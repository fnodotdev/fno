//! The composer's source picker: one search box with PR, Branch and Node
//! tabs. A PR launches on its head branch (made local before the request is
//! sent), a branch on itself, a node binds the launch. Rows already in use
//! stay visible, greyed, with the agent's name.

use std::time::Duration;

use serde::Deserialize;

use super::super::View;
use super::{push_entry, write_msg, AgentLaunchRequest, ClientMsg, Launcher, Phase, PickerAction};
use crate::popup::PopupRow;

/// Why a source lookup or a source-picked launch stopped. `Display` is the
/// reason the composer shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SourceError {
    /// The PR list could not be read or parsed.
    Prs(String),
    GitTimedOut,
    Git(String),
    /// The local branch is not the PR head after the fetch.
    HeadMismatch {
        local: String,
        have: String,
        want: String,
        git: String,
    },
    InUse {
        what: String,
        agent: String,
    },
    RemoteHost,
    NeedsWorktree,
    Send(String),
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Prs(why) | Self::Git(why) => f.write_str(why),
            Self::GitTimedOut => f.write_str("git timed out"),
            Self::HeadMismatch {
                local,
                have,
                want,
                git,
            } => {
                write!(f, "{local}: local {have} is not the PR head {want}")?;
                if git.is_empty() {
                    Ok(())
                } else {
                    write!(f, "; git: {git}")
                }
            }
            Self::InUse { what, agent } => write!(f, "{what} is {}", in_use(agent)),
            Self::RemoteHost => {
                f.write_str("a PR launches on this machine only; set Run on to Local")
            }
            Self::NeedsWorktree => {
                f.write_str("a PR launch needs a worktree; tick the worktree box")
            }
            Self::Send(why) => write!(f, "launch send failed: {why}"),
        }
    }
}

/// A PR launch needs this machine's checkout and a worktree: a remote host or
/// an unticked box would cut the branch fresh from origin/main instead.
pub(crate) fn pr_refusal(remote: bool, worktree: bool) -> Option<SourceError> {
    if remote {
        Some(SourceError::RemoteHost)
    } else if !worktree {
        Some(SourceError::NeedsWorktree)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SourceTab {
    Pr,
    #[default]
    Branch,
    Node,
}

impl SourceTab {
    const ALL: [Self; 3] = [Self::Pr, Self::Branch, Self::Node];

    fn label(self) -> &'static str {
        match self {
            Self::Pr => "PR",
            Self::Branch => "Branch",
            Self::Node => "Node",
        }
    }

    pub(crate) fn step(self, delta: i32) -> Self {
        let at = Self::ALL.iter().position(|t| *t == self).unwrap_or(1) as i32;
        Self::ALL
            .get((at + delta).rem_euclid(3) as usize)
            .copied()
            .unwrap_or_default()
    }
}

/// A pull request candidate. `number` is the identity: two heads sharing a
/// short branch name (a fork) stay distinct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PullRequest {
    pub number: u64,
    pub title: String,
    pub head_ref: String,
    pub head_oid: String,
    pub cross_repository: bool,
}

impl PullRequest {
    /// The local branch the PR's head lives on: the head ref for a same-repo
    /// PR, `pr-<number>` for a fork so a colliding short name never clobbers
    /// another ref.
    pub(crate) fn local_name(&self) -> String {
        if self.cross_repository {
            format!("pr-{}", self.number)
        } else {
            self.head_ref.clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Worktree {
    pub path: String,
    pub branch: Option<String>,
}

/// One project's lookup: PRs plus everything occupancy reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceRead {
    pub prs: Result<Vec<PullRequest>, SourceError>,
    pub worktrees: Vec<Worktree>,
    /// (agent name, cwd) of every live roster agent.
    pub agents: Vec<(String, String)>,
    /// (node id, holder) of every live node claim.
    pub claims: Vec<(String, String)>,
    /// A worktree, agent or claim read failed: occupancy is unknown, so the
    /// empty lists above must not read as "everything is free".
    pub unchecked: bool,
}

/// The picker's state on the launcher. `read` belongs to `cwd`; a read for a
/// project other than the draft's is never shown.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SourceState {
    pub tab: SourceTab,
    pub cwd: String,
    pub read: Option<SourceRead>,
    pub want: bool,
}

impl SourceState {
    pub(crate) fn read_for(&self, cwd: &str) -> Option<&SourceRead> {
        (self.cwd == cwd).then_some(self.read.as_ref()).flatten()
    }
}

/// Point the state at the draft's project and ask for a fresh lookup.
pub(crate) fn want_read(l: &mut Launcher) {
    l.source.cwd = l.draft.cwd();
    l.source.read = None;
    l.source.want = !l.source.cwd.is_empty() && l.draft.host.is_none();
}

/// Take the pending lookup request, if any.
pub(crate) fn take_want(view: &mut super::super::View) -> Option<String> {
    let l = view.launcher.as_mut()?;
    std::mem::take(&mut l.source.want).then(|| l.source.cwd.clone())
}

/// A lookup landed. A read for a project the draft has left is dropped.
pub(crate) fn land(view: &mut super::super::View, cwd: &str, read: SourceRead) {
    if let Some(l) = view.launcher.as_mut() {
        if l.source.cwd == cwd && l.draft.cwd() == cwd {
            l.source.read = Some(read);
        }
    }
}

// -- occupancy ---------------------------------------------------------------

impl SourceRead {
    /// The agent working in the worktree that holds `branch`, if one is live.
    pub(crate) fn branch_user(&self, branch: &str) -> Option<&str> {
        // The main checkout contains its nested worktrees, so an agent
        // belongs to the DEEPEST worktree holding its cwd.
        self.agents
            .iter()
            .find(|(_, cwd)| {
                self.worktrees
                    .iter()
                    .filter(|w| inside(cwd, &w.path))
                    .max_by_key(|w| w.path.trim_end_matches('/').len())
                    .is_some_and(|w| w.branch.as_deref() == Some(branch))
            })
            .map(|(name, _)| name.as_str())
    }

    pub(crate) fn node_user(&self, id: &str) -> Option<&str> {
        self.claims
            .iter()
            .find(|(n, _)| n == id)
            .map(|(_, holder)| holder.as_str())
    }
}

fn inside(cwd: &str, root: &str) -> bool {
    let root = root.trim_end_matches('/');
    cwd == root || cwd.strip_prefix(root).is_some_and(|r| r.starts_with('/'))
}

// -- rows --------------------------------------------------------------------

fn tab_strip(tab: SourceTab) -> String {
    SourceTab::ALL
        .iter()
        .map(|t| {
            if *t == tab {
                format!("[{}]", t.label())
            } else {
                t.label().to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("  ")
}

/// The picker's first row: the tab strip. The popup lifts it into the title.
pub(crate) fn tab_header(tab: SourceTab) -> PopupRow {
    PopupRow::Header(tab_strip(tab))
}

fn note(rows: &mut Vec<PopupRow>, actions: &mut Vec<Option<PickerAction>>, text: &str) {
    push_entry(rows, actions, "\u{2022}", text, "", false, None);
}

/// One line above the rows when occupancy could not be read. Rows stay
/// pickable: the read failing is not a reason to refuse a launch.
pub(crate) fn unchecked_note(
    read: Option<&SourceRead>,
    rows: &mut Vec<PopupRow>,
    actions: &mut Vec<Option<PickerAction>>,
) {
    if read.is_some_and(|r| r.unchecked) {
        note(rows, actions, "could not check what is in use");
    }
}

fn in_use(agent: &str) -> String {
    format!("in use by {agent}")
}

pub(crate) fn pr_rows(
    l: &Launcher,
    rows: &mut Vec<PopupRow>,
    actions: &mut Vec<Option<PickerAction>>,
) {
    if l.draft.host.is_some() {
        note(
            rows,
            actions,
            "PRs are listed for projects on this machine only",
        );
        return;
    }
    let Some(read) = l.source.read_for(&l.draft.cwd()) else {
        note(rows, actions, "loading pull requests...");
        return;
    };
    unchecked_note(Some(read), rows, actions);
    match &read.prs {
        Err(why) => note(rows, actions, &format!("could not read PRs: {why}")),
        Ok(prs) if prs.is_empty() => note(rows, actions, "no open pull requests"),
        Ok(prs) => {
            for pr in prs {
                let user = read.branch_user(&pr.local_name());
                let picked = l.draft.pr.as_ref().is_some_and(|p| p.number == pr.number);
                let hint = match user {
                    Some(agent) => in_use(agent),
                    None if pr.cross_repository => format!("fork {}", pr.head_ref),
                    None => pr.head_ref.clone(),
                };
                push_entry(
                    rows,
                    actions,
                    if picked { "\u{2713}" } else { "\u{2022}" },
                    &format!("#{} {}", pr.number, pr.title),
                    &hint,
                    user.is_none(),
                    user.is_none().then(|| PickerAction::PickPr(pr.clone())),
                );
            }
        }
    }
}

pub(crate) fn node_rows(
    l: &Launcher,
    backlog: &[crate::proto::BacklogCard],
    rows: &mut Vec<PopupRow>,
    actions: &mut Vec<Option<PickerAction>>,
) {
    let read = l.source.read_for(&l.draft.cwd());
    unchecked_note(read, rows, actions);
    if backlog.is_empty() {
        note(rows, actions, "no backlog cards");
        return;
    }
    for card in backlog {
        let user = read.and_then(|r| r.node_user(&card.id));
        let picked = l.draft.source_node.as_deref() == Some(card.id.as_str());
        let hint = user.map(in_use).unwrap_or_else(|| card.priority.clone());
        push_entry(
            rows,
            actions,
            if picked { "\u{2713}" } else { "\u{2022}" },
            &format!("{} {}", card.id, card.slug),
            &hint,
            user.is_none(),
            user.is_none()
                .then(|| PickerAction::PickNode(card.id.clone())),
        );
    }
}

// -- reads -------------------------------------------------------------------

#[derive(Deserialize)]
struct GhPr {
    number: u64,
    title: String,
    #[serde(rename = "headRefName")]
    head_ref: String,
    #[serde(rename = "headRefOid")]
    head_oid: String,
    #[serde(rename = "isCrossRepository", default)]
    cross: bool,
}

pub(crate) fn parse_prs(json: &str) -> Result<Vec<PullRequest>, SourceError> {
    let rows: Vec<GhPr> = serde_json::from_str(json)
        .map_err(|e| SourceError::Prs(format!("unreadable gh output: {e}")))?;
    Ok(rows
        .into_iter()
        .map(|p| PullRequest {
            number: p.number,
            title: p.title,
            head_ref: p.head_ref,
            head_oid: p.head_oid,
            cross_repository: p.cross,
        })
        .collect())
}

pub(crate) fn parse_worktrees(porcelain: &str) -> Vec<Worktree> {
    let mut out: Vec<Worktree> = Vec::new();
    for line in porcelain.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            out.push(Worktree {
                path: path.to_string(),
                branch: None,
            });
        } else if let Some(b) = line.strip_prefix("branch refs/heads/") {
            if let Some(w) = out.last_mut() {
                w.branch = Some(b.to_string());
            }
        }
    }
    out
}

fn parse_agents(json: &str) -> Option<Vec<(String, String)>> {
    #[derive(Deserialize)]
    struct Row {
        name: String,
        #[serde(default)]
        cwd: String,
        #[serde(default)]
        liveness: String,
    }
    #[derive(Deserialize)]
    struct Doc {
        agents: Vec<Row>,
    }
    serde_json::from_str::<Doc>(json)
        .map(|d| {
            d.agents
                .into_iter()
                .filter(|a| a.liveness == "alive" && !a.cwd.is_empty())
                .map(|a| (a.name, a.cwd))
                .collect()
        })
        .ok()
}

fn parse_claims(json: &str) -> Option<Vec<(String, String)>> {
    #[derive(Deserialize)]
    struct Row {
        key: String,
        #[serde(default)]
        state: String,
        #[serde(default)]
        holder: String,
    }
    serde_json::from_str::<Vec<Row>>(json)
        .map(|rows| {
            rows.into_iter()
                .filter(|r| r.state == "live")
                .filter_map(|r| Some((r.key.strip_prefix("node:")?.to_string(), r.holder)))
                .collect()
        })
        .ok()
}

const READ_TIMEOUT: Duration = Duration::from_secs(20);

async fn run(argv: &[&str], deadline: tokio::time::Instant) -> Option<(bool, String, String)> {
    crate::dispatch_launch::run_fno_captured(argv, READ_TIMEOUT, deadline).await
}

/// One counted `fno` read (15 s limit inside the door) off the async thread,
/// under the lookup's deadline. `None` on a failure or timeout.
async fn fno_read(args: &[&str], deadline: tokio::time::Instant) -> Option<String> {
    let owned: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let read = tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        crate::plugins_feed::fno_read_json(&refs)
    });
    let bytes = tokio::time::timeout_at(deadline, read)
        .await
        .ok()?
        .ok()?
        .ok()?;
    String::from_utf8(bytes).ok()
}

/// Occupancy facts only: worktrees, live agents, live node claims.
async fn read_occupancy(cwd: &str, deadline: tokio::time::Instant) -> SourceRead {
    let wt = ["git", "-C", cwd, "worktree", "list", "--porcelain"];
    let (wt, ag, cl) = tokio::join!(
        run(&wt, deadline),
        fno_read(&["agent", "session", "list", "--json"], deadline),
        fno_read(
            &["agent", "claim", "list", "--prefix", "node:", "--json"],
            deadline
        )
    );
    let worktrees = wt.filter(|r| r.0).map(|r| parse_worktrees(&r.1));
    let agents = ag.and_then(|s| parse_agents(&s));
    let claims = cl.and_then(|s| parse_claims(&s));
    SourceRead {
        prs: Ok(Vec::new()),
        unchecked: worktrees.is_none() || agents.is_none() || claims.is_none(),
        worktrees: worktrees.unwrap_or_default(),
        agents: agents.unwrap_or_default(),
        claims: claims.unwrap_or_default(),
    }
}

/// The full lookup the picker shows: open PRs from `gh` in the project
/// checkout, plus occupancy.
pub(crate) async fn read(cwd: String) -> SourceRead {
    let deadline = tokio::time::Instant::now() + READ_TIMEOUT;
    // `gh` has no `-C`: `sh` enters the checkout, then execs it.
    let gh = [
        "sh",
        "-c",
        "cd \"$1\" && shift && exec \"$@\"",
        "sh",
        cwd.as_str(),
        "gh",
        "pr",
        "list",
        "--state",
        "open",
        "--limit",
        "100",
        "--json",
        "number,title,headRefName,headRefOid,isCrossRepository",
    ];
    let (prs, mut read) = tokio::join!(run(&gh, deadline), read_occupancy(&cwd, deadline));
    read.prs = match prs {
        Some((true, out, _)) => parse_prs(&out),
        Some((false, _, err)) => Err(SourceError::Prs(
            err.lines().next().unwrap_or("gh failed").trim().to_string(),
        )),
        None => Err(SourceError::Prs("gh timed out".to_string())),
    };
    read
}

// -- launch gate -------------------------------------------------------------

fn short(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}

async fn git(cwd: &str, args: &[&str]) -> Result<String, SourceError> {
    let mut argv = vec!["git", "-C", cwd];
    argv.extend_from_slice(args);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    match crate::dispatch_launch::run_fno_captured(&argv, Duration::from_secs(60), deadline).await {
        Some((true, out, _)) => Ok(out.trim().to_string()),
        Some((false, _, err)) => Err(SourceError::Git(err.trim().to_string())),
        None => Err(SourceError::GitTimedOut),
    }
}

/// Make the PR's head a local branch before the launch request goes out.
/// Without a local ref, `ensure` would cut a NEW branch of that name from
/// origin/main and the agent would start on the wrong code with no error.
/// The fetch never forces; the ref must equal the PR head afterwards.
pub(crate) async fn materialize(
    cwd: &str,
    pr: &PullRequest,
    worktrees: &[Worktree],
) -> Result<String, SourceError> {
    let local = pr.local_name();
    let checked_out = worktrees
        .iter()
        .any(|w| w.branch.as_deref() == Some(local.as_str()));
    let mut fetch_err = String::new();
    if !checked_out {
        let spec = format!("refs/pull/{}/head:refs/heads/{local}", pr.number);
        if let Err(e) = git(cwd, &["fetch", "origin", &spec]).await {
            fetch_err = e.to_string();
        }
    }
    let have = git(
        cwd,
        &["rev-parse", "--verify", &format!("refs/heads/{local}")],
    )
    .await
    .unwrap_or_default();
    if have == pr.head_oid {
        return Ok(local);
    }
    Err(SourceError::HeadMismatch {
        local,
        have: if have.is_empty() {
            "(missing)".to_string()
        } else {
            short(&have).to_string()
        },
        want: short(&pr.head_oid).to_string(),
        git: fetch_err,
    })
}

/// Who already holds what this launch would use: the node, the PR's head
/// branch, or a plainly picked branch.
fn occupied(
    read: &SourceRead,
    pr: Option<&PullRequest>,
    node: Option<&str>,
    branch: Option<&str>,
) -> Option<SourceError> {
    let in_use = |what: String, who: &str| SourceError::InUse {
        what,
        agent: who.to_string(),
    };
    if let Some(who) = node.and_then(|id| read.node_user(id)) {
        return Some(in_use(node.unwrap_or_default().to_string(), who));
    }
    if let Some(pr) = pr {
        return read
            .branch_user(&pr.local_name())
            .map(|who| in_use(format!("#{}", pr.number), who));
    }
    branch.and_then(|b| read.branch_user(b).map(|who| in_use(b.to_string(), who)))
}

/// Last check before a source-picked launch is sent: re-read occupancy so a
/// result taken since the lookup cannot dispatch a duplicate, then make a PR
/// head local. Returns the branch a PR launch checks out.
pub(crate) async fn admit(
    cwd: &str,
    pr: Option<&PullRequest>,
    node: Option<&str>,
    branch: Option<&str>,
) -> Result<Option<String>, SourceError> {
    let deadline = tokio::time::Instant::now() + READ_TIMEOUT;
    let read = read_occupancy(cwd, deadline).await;
    if let Some(err) = occupied(&read, pr, node, branch) {
        return Err(err);
    }
    match pr {
        Some(pr) => materialize(cwd, pr, &read.worktrees).await.map(Some),
        None => Ok(None),
    }
}

/// The PR or node the draft's source picker chose, if either.
pub(crate) fn picked(view: &View) -> Option<(Option<PullRequest>, Option<String>)> {
    view.launcher
        .as_ref()
        .map(|l| (l.draft.pr.clone(), l.draft.source_node.clone()))
        .filter(|(pr, node)| pr.is_some() || node.is_some())
}

/// Refuse a PR launch that cannot run on a local worktree. True when it
/// refused; the card then shows the reason and nothing was sent.
pub(crate) fn refuse_pr(
    view: &mut View,
    request: &AgentLaunchRequest,
    picked: Option<&(Option<PullRequest>, Option<String>)>,
) -> bool {
    if !picked.is_some_and(|(pr, _)| pr.is_some()) {
        return false;
    }
    let Some(refusal) = pr_refusal(request.host.is_some(), request.worktree) else {
        return false;
    };
    if let Some(l) = view.launcher.as_mut() {
        l.phase = Phase::Refused {
            request_id: request.request_id,
            reason: refusal.to_string(),
        };
    }
    true
}

/// Start the occupancy re-read and the PR fetch off the UI loop; the result
/// lands through `finish_admit`. Without the client's channel (a test) the
/// check runs inline.
pub(crate) async fn begin_admit(
    view: &mut View,
    sock_w: &mut (impl tokio::io::AsyncWrite + Unpin),
    request: AgentLaunchRequest,
    pr: Option<PullRequest>,
    node: Option<String>,
) -> Result<(), SourceError> {
    let tx = view.admit_tx.clone();
    let Some(l) = view.launcher.as_mut() else {
        return Ok(());
    };
    l.checking = true;
    let squad = l.squad;
    let work = async move {
        // Occupancy reads this machine's worktrees: a remote launch has none.
        let branch = request.branch.clone().filter(|_| request.host.is_none());
        let result = admit(
            &request.cwd,
            pr.as_ref(),
            node.as_deref(),
            branch.as_deref(),
        )
        .await;
        AdmitDone::new(squad, request, result)
    };
    match tx {
        Some(tx) => {
            tokio::spawn(async move {
                tx.send(work.await).ok();
            });
            Ok(())
        }
        None => finish_admit(view, sock_w, work.await).await,
    }
}

/// What the off-loop source check returns for one armed launch.
pub(crate) struct AdmitDone {
    squad: u64,
    request: AgentLaunchRequest,
    result: Result<Option<String>, SourceError>,
}

impl AdmitDone {
    pub(crate) fn new(
        squad: u64,
        request: AgentLaunchRequest,
        result: Result<Option<String>, SourceError>,
    ) -> Self {
        Self {
            squad,
            request,
            result,
        }
    }
}

/// The source check landed. Drop it when the attempt was cancelled, the
/// draft changed since, or the card closed; otherwise refuse or send.
pub(crate) async fn finish_admit(
    view: &mut View,
    sock_w: &mut (impl tokio::io::AsyncWrite + Unpin),
    done: AdmitDone,
) -> Result<(), SourceError> {
    let AdmitDone {
        squad,
        mut request,
        result,
    } = done;
    let request_id = request.request_id;
    let live = view.launcher.as_ref().is_some_and(|l| l.squad == squad);
    let l = if live {
        view.launcher.as_mut()
    } else {
        view.launcher_closed.get_mut(&squad)
    };
    let Some(l) = l else {
        return Ok(());
    };
    if l.armed != Some(request_id) {
        return Ok(());
    }
    l.checking = false;
    if l.draft.revision != request.revision || !live {
        l.armed = None;
        l.phase = Phase::Editing;
        return Ok(());
    }
    match result {
        Err(reason) => {
            l.armed = None;
            l.phase = Phase::Refused {
                request_id,
                reason: reason.to_string(),
            };
            Ok(())
        }
        Ok(branch) => {
            if let Some(branch) = branch {
                request.worktree = true;
                request.branch = Some(branch);
            }
            send_launch(view, sock_w, request).await
        }
    }
}

pub(crate) async fn send_launch(
    view: &mut View,
    sock_w: &mut (impl tokio::io::AsyncWrite + Unpin),
    request: AgentLaunchRequest,
) -> Result<(), SourceError> {
    let request_id = request.request_id;
    write_msg(sock_w, &ClientMsg::AgentLaunch(request))
        .await
        .map_err(|e| {
            // The send failed before the server ever saw the request: no
            // attempt exists, so the dock returns to editing with the
            // draft intact and the reason visible.
            if let Some(l) = view.launcher.as_mut() {
                l.armed = None;
                l.phase = Phase::Refused {
                    request_id,
                    reason: format!("send failed: {e}"),
                };
            }
            SourceError::Send(e.to_string())
        })
}

/// The staged picker the `composer-source-*` snapshot views shoot: fixture
/// branches, PRs, worktrees, one agent and one claimed node, so every tab
/// shows a free row, an in-use row and the fork case.
pub(crate) fn for_snapshot(view: &mut super::super::View, tab: SourceTab) {
    use super::{CatalogOutcome, Focus, ProjectFacts};
    super::focus_chip_for_snapshot(view, 0, 0);
    let Some(cwd) = view.launcher.as_ref().map(|l| l.draft.cwd()) else {
        return;
    };
    if let Some(CatalogOutcome::Ok(_, _, facts)) = view.launcher_catalog.as_mut() {
        facts.clear();
        facts.push(ProjectFacts {
            cwd: cwd.clone(),
            current: Some("main".into()),
            branches: vec!["main".into(), "idle".into(), "busy".into()],
            policy: Ok("external".into()),
        });
    }
    let card = |id: &str, slug: &str, priority: &str| -> Option<crate::proto::BacklogCard> {
        serde_json::from_value(serde_json::json!({
            "id": id, "slug": slug, "priority": priority, "state": "Ready"
        }))
        .ok()
    };
    view.backlog = [
        card("x-5", "composer-attachments", "p2"),
        card("x-9", "retry-the-spawn-door", "p1"),
        card("x-12", "board-column-order", "p3"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let pr = |number, head: &str, title: &str, cross| PullRequest {
        number,
        title: title.into(),
        head_ref: head.into(),
        head_oid: "a".repeat(40),
        cross_repository: cross,
    };
    let read = SourceRead {
        prs: Ok(vec![
            pr(11, "idle", "Tidy the idle worker", false),
            pr(12, "busy", "Fork fix with a shared short name", true),
            pr(13, "busy", "Retry the spawn door", false),
        ]),
        worktrees: vec![
            Worktree {
                path: format!("{cwd}/wt/busy"),
                branch: Some("busy".into()),
            },
            Worktree {
                path: format!("{cwd}/wt/idle"),
                branch: Some("idle".into()),
            },
        ],
        agents: vec![("worker-a".into(), format!("{cwd}/wt/busy"))],
        claims: vec![("x-9".into(), "worker-a".into())],
        unchecked: false,
    };
    let (catalog, backlog) = (view.launcher_catalog.clone(), view.backlog.clone());
    let Some(l) = view.launcher.as_mut() else {
        return;
    };
    l.focus = Focus::Branch;
    l.source.tab = tab;
    super::open_picker_at(l, &catalog, &backlog, super::INLINE_ANCHOR, Focus::Branch);
    l.source.cwd = cwd;
    l.source.read = Some(read);
    l.source.want = false;
    let (rows, actions) = super::picker_rows(l, Focus::Branch, &catalog, &backlog);
    if let Some(mut picker) = l.picker.take() {
        picker.all_rows = rows;
        picker.all_actions = actions;
        super::rebuild_picker(l, picker);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(number: u64, head: &str, cross: bool) -> PullRequest {
        PullRequest {
            number,
            title: "t".into(),
            head_ref: head.into(),
            head_oid: "0".repeat(40),
            cross_repository: cross,
        }
    }

    #[test]
    fn fork_head_gets_its_own_local_name() {
        assert_eq!(pr(7, "fix", false).local_name(), "fix");
        assert_eq!(pr(8, "fix", true).local_name(), "pr-8");
    }

    #[test]
    fn a_branch_is_in_use_only_while_a_live_agent_sits_in_its_worktree() {
        let read = SourceRead {
            prs: Ok(Vec::new()),
            worktrees: parse_worktrees(
                "worktree /r\nHEAD aa\nbranch refs/heads/main\n\nworktree /r/wt/a\nHEAD bb\nbranch refs/heads/a\n\nworktree /r/wt/b\nHEAD cc\nbranch refs/heads/b\n",
            ),
            agents: vec![("w1".into(), "/r/wt/a/crates".into())],
            claims: vec![("x-1".into(), "t:1".into())],
            unchecked: false,
        };
        assert_eq!(read.branch_user("a"), Some("w1"));
        assert_eq!(
            read.branch_user("main"),
            None,
            "a nested worktree's agent is not the main checkout's"
        );
        assert_eq!(read.branch_user("b"), None);
        assert_eq!(read.branch_user("missing"), None);
        assert_eq!(read.node_user("x-1"), Some("t:1"));
        assert_eq!(read.node_user("x-2"), None);
        assert!(!inside("/r/wt/ab", "/r/wt/a"));
    }

    #[test]
    fn a_plain_branch_pick_is_rechecked_for_occupancy_at_submit() {
        let read = SourceRead {
            prs: Ok(Vec::new()),
            worktrees: parse_worktrees("worktree /r/wt/a\nHEAD aa\nbranch refs/heads/a\n"),
            agents: vec![("w1".into(), "/r/wt/a".into())],
            claims: Vec::new(),
            unchecked: false,
        };
        assert_eq!(
            occupied(&read, None, None, Some("a")).map(|e| e.to_string()),
            Some("a is in use by w1".to_string())
        );
        assert!(occupied(&read, None, None, Some("b")).is_none());
        assert!(occupied(&read, None, None, None).is_none());
    }

    #[test]
    fn gh_and_claim_json_parse() {
        let prs = parse_prs(
            r#"[{"number":3,"title":"a","headRefName":"f","headRefOid":"abc","isCrossRepository":true}]"#,
        )
        .unwrap();
        assert_eq!(
            prs.first().map(PullRequest::local_name).as_deref(),
            Some("pr-3")
        );
        assert!(parse_prs("nope").is_err());
        let claims = parse_claims(
            r#"[{"key":"node:x-1","state":"live","holder":"h"},{"key":"node:x-2","state":"suspect","holder":"h"}]"#,
        )
        .unwrap();
        assert!(parse_claims("nope").is_none() && parse_agents("nope").is_none());
        assert_eq!(claims, vec![("x-1".to_string(), "h".to_string())]);
    }

    fn sh(dir: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
            .wait_with_output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[tokio::test]
    async fn a_pr_head_with_no_local_ref_never_launches_on_a_fresh_branch() {
        let root = std::env::temp_dir().join(format!("fno-source-picker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (origin, work) = (root.join("origin"), root.join("work"));
        std::fs::create_dir_all(&origin).unwrap();
        sh(&origin, &["init", "-q", "-b", "main"]);
        sh(&origin, &["commit", "-q", "--allow-empty", "-m", "base"]);
        sh(&origin, &["checkout", "-q", "-b", "feat"]);
        sh(&origin, &["commit", "-q", "--allow-empty", "-m", "pr head"]);
        let head = sh(&origin, &["rev-parse", "HEAD"]);
        sh(&origin, &["update-ref", "refs/pull/5/head", &head]);
        sh(&origin, &["checkout", "-q", "main"]);
        let cloned = std::process::Command::new("git")
            .args(["clone", "-q"])
            .arg(&origin)
            .arg(&work)
            .status()
            .unwrap();
        assert!(cloned.success());
        let cwd = work.to_string_lossy().into_owned();
        let mut p = pr(5, "feat", false);
        p.head_oid = head.clone();

        // The clone has no local `feat`: materialize makes it from the PR ref.
        assert_eq!(materialize(&cwd, &p, &[]).await, Ok("feat".to_string()));
        assert_eq!(sh(&work, &["rev-parse", "refs/heads/feat"]), head);

        // A PR whose ref cannot be fetched and has no local ref is refused,
        // never answered with a branch cut from main.
        let mut gone = pr(99, "ghost", false);
        gone.head_oid = head;
        let refused = materialize(&cwd, &gone, &[]).await.unwrap_err().to_string();
        assert!(refused.contains("(missing)"), "{refused}");
        let local = std::process::Command::new("git")
            .arg("-C")
            .arg(&work)
            .args(["rev-parse", "--verify", "refs/heads/ghost"])
            .status()
            .unwrap();
        assert!(!local.success());
        let _ = std::fs::remove_dir_all(&root);
    }
}
