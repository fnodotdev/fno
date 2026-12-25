//! The HQ fold: the fleet map, the backlog rows and this mux's
//! agent rows become machines, the leads on each machine, and seats.

use crate::backlog_model::Inputs;
use crate::proto::AgentRow;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The status words on the wire, in the order a lead lists its seats. A
/// blocked seat cannot work at all, so it lists first.
pub const STATUS_ORDER: [&str; 5] = ["blocked", "writing", "parked", "quiet", "unknown"];

pub struct FleetInputs {
    pub fleet: Result<Value, String>,
    pub backlog: Inputs,
    pub measured_at: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Work {
    pub id: String,
    pub title: Option<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub difficulty: Option<String>,
    pub plan: Option<String>,
    pub pr: Option<u64>,
    pub pr_url: Option<String>,
    pub epic: Option<(String, Option<String>)>,
    /// The node's description, when it is plain text.
    pub details: Option<String>,
}

/// The per-session use a seat's machine publishes, parsed once per seat
/// row (docs/rust-style.md R1). Absent keys read `None`: absence, never
/// zero.
#[derive(Debug, Default, Deserialize)]
struct SeatUse {
    compactions: Option<u64>,
    tokens: Option<u64>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    cost_cents: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Seat {
    pub name: String,
    /// The short handle `fno agent session attach` takes.
    pub short: String,
    pub session_id: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub model_basis: Option<String>,
    /// The vendor lane the session bills: the beat's `route` key, the same
    /// published axis the fleet top folds, so the org seat data speaks the
    /// lane cascade's coarsest key. `None` when the beat carries none; the
    /// cascade then falls to the harness axis, never a wrong lane.
    pub route: Option<String>,
    pub started_at: Option<String>,
    pub last_message_at: Option<String>,
    pub cwd: Option<String>,
    pub role: Option<String>,
    /// The published project, else the node's graph project.
    pub project: Option<String>,
    pub context_pct: Option<i64>,
    pub rss_mb: Option<f64>,
    /// The per-session use the seat's machine publishes: compaction
    /// boundaries, the four token classes and the priced cost in cents
    /// (models.dev list rates). `None` when its machine publishes no usage;
    /// a published zero is a real reading.
    pub compactions: Option<u64>,
    /// The session's token total. A machine can publish it without the
    /// classes.
    pub tokens: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub cost_cents: Option<u64>,
    /// The turn facts. Null when the seat's machine publishes none or its
    /// harness has no transcript reader.
    pub last_message: Option<String>,
    pub last_prompt: Option<String>,
    pub user_turns: Option<i64>,
    pub progress: Option<String>,
    pub status: &'static str,
    pub status_age_s: Option<i64>,
    pub work: Option<Work>,
    /// This mux's registry row, joined by full session id only. Only a
    /// joined seat takes action keys.
    #[serde(skip)]
    pub local: Option<AgentRow>,
}

#[derive(Debug, Clone, Default, Serialize)]
/// The seats on one machine that report to one lead. `name` is the lead's
/// seat name, or [`NO_LEAD`].
pub struct Lead {
    pub name: String,
    pub seats: Vec<Seat>,
}

/// The group of seats whose spawner chain reaches no seat with a role.
pub const NO_LEAD: &str = "no lead";

/// One fleet session, as the lead walk reads it.
struct Link {
    name: String,
    session_id: Option<String>,
    parent: Option<String>,
    role: Option<String>,
}

/// The lead a session reports to: itself when it holds a role, else the
/// first seat with a role up its spawner chain. `parent` is the spawner's
/// session id prefix. The walk stops after 8 steps, so a loop reads as no
/// lead.
fn lead_of(s: &Value, links: &[Link]) -> Option<String> {
    if text(s, "role").is_some() {
        return text(s, "name");
    }
    let mut parent = text(s, "parent");
    for _ in 0..8 {
        let p = parent?;
        let up = links
            .iter()
            .find(|l| l.session_id.as_deref().is_some_and(|id| id.starts_with(&p)))?;
        if up.role.is_some() {
            return Some(up.name.clone());
        }
        parent = up.parent.clone();
    }
    None
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Machine {
    pub id: String,
    pub host: String,
    pub local: bool,
    pub fresh: bool,
    pub age_s: i64,
    pub verdict: Option<String>,
    pub cpu: Option<f64>,
    pub mem_used: Option<f64>,
    pub cap: Option<i64>,
    pub takes_work: bool,
    /// The person the machine's beat names: a stated display name, never
    /// proof.
    pub owner: Option<String>,
    /// The machine's configured name. Null means the page shows the host.
    pub display_name: Option<String>,
    pub lanes: Vec<Lane>,
    pub leads: Vec<Lead>,
}

/// One provider lane as the spawn gate counts it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Lane {
    pub provider: String,
    pub cap: Option<i64>,
    pub count: Option<i64>,
    #[serde(default)]
    pub full: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Fleet {
    pub machines: Vec<Machine>,
    /// fleet top's own notice (no `store.remote_url`) or its primary error.
    pub notice: Option<String>,
    pub seat_error: Option<String>,
    pub measured_at: u64,
}

impl Fleet {
    pub fn seats(&self) -> impl Iterator<Item = &Seat> {
        self.machines
            .iter()
            .flat_map(|m| &m.leads)
            .flat_map(|p| &p.seats)
    }
}

/// `fno agent fleet top --machines --json` beside the backlog read, each
/// with its own failure, on the same 30 s bound the org fold had.
pub async fn gather(graph: &std::path::Path, agents: Vec<AgentRow>) -> FleetInputs {
    let (backlog, fleet) = tokio::join!(crate::backlog_model::gather(graph, agents), read_fleet());
    FleetInputs {
        fleet,
        backlog,
        measured_at: chrono::Utc::now().timestamp().max(0) as u64,
    }
}

/// The fleet top read, with each failure named.
pub async fn read_fleet() -> Result<Value, String> {
    match crate::org_model::tab_read(crate::org_model::FLEET_TOP_ARGV, Vec::new()).await {
        None => Err("fleet top timed out after 30s".into()),
        Some(Err(error)) => Err(format!("fleet top could not run: {error}")),
        Some(Ok(output)) if !output.status.success() => Err(format!(
            "fleet top exited {}: {}",
            output
                .status
                .code()
                .map(|n| n.to_string())
                .unwrap_or_else(|| "by signal".into()),
            String::from_utf8_lossy(&output.stderr).trim()
        )),
        Some(Ok(output)) => serde_json::from_slice(&output.stdout)
            .map_err(|e| format!("fleet top invalid JSON: {e}")),
    }
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// A pane with no harness, or a shell, is not a seat.
pub(super) fn is_shell(harness: Option<&str>) -> bool {
    harness.is_none_or(|h| matches!(h, "zsh" | "bash" | "sh" | "fish" | "shell"))
}

fn work_of(backlog: &Inputs, id: &str) -> Work {
    let Some(node) = crate::backlog_model::node(backlog, id) else {
        return Work {
            id: id.into(),
            ..Work::default()
        };
    };
    Work {
        id: id.into(),
        title: Some(node.card.title.clone()),
        status: node.card.status.as_ref().map(|s| s.as_str().to_string()),
        priority: node.card.priority.clone(),
        difficulty: node.difficulty.clone(),
        plan: node.plan_path.clone(),
        pr: node.prs.first().map(|p| p.number),
        pr_url: node.prs.first().and_then(|p| p.url.clone()),
        epic: node.parent.first().map(|l| (l.id.clone(), l.title.clone())),
        details: node
            .details
            .as_ref()
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

/// The pure fold. A seat sits under the lead it reports to, on its own
/// machine; a lead on another machine still names the group.
pub fn fold(map: &Value, backlog: &Inputs, agents: &[AgentRow], measured_at: u64) -> Fleet {
    let links: Vec<Link> = map["machines"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|m| m["sessions"].as_array().into_iter().flatten())
        .filter_map(|s| {
            Some(Link {
                name: text(s, "name")?,
                session_id: text(s, "session_id"),
                parent: text(s, "parent"),
                role: text(s, "role"),
            })
        })
        .collect();
    let mut machines: Vec<Machine> = map["machines"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let host = text(m, "host").unwrap_or_else(|| "unknown host".into());
            let id = text(m, "machine_id").unwrap_or_else(|| host.clone());
            let mut leads: Vec<Lead> = Vec::new();
            for s in m["sessions"].as_array().into_iter().flatten() {
                let harness = text(s, "harness");
                if is_shell(harness.as_deref()) {
                    continue;
                }
                let Some(name) = text(s, "name") else {
                    continue;
                };
                let node = text(s, "node");
                let work = node.as_deref().map(|n| work_of(backlog, n));
                let project = text(s, "project").or_else(|| {
                    node.as_deref()
                        .and_then(|n| crate::backlog_model::resolve_row(backlog, n))
                        .and_then(|row| row.project().map(str::to_string))
                });
                let lead = lead_of(s, &links).unwrap_or_else(|| NO_LEAD.into());
                let session_id = text(s, "session_id");
                let short = text(s, "session")
                    .or_else(|| session_id.as_ref().map(|id| id.chars().take(8).collect()))
                    .unwrap_or_else(|| name.clone());
                let status = text(s, "status")
                    .and_then(|w| STATUS_ORDER.iter().copied().find(|o| *o == w))
                    .unwrap_or("unknown");
                let local = session_id.as_deref().and_then(|sid| {
                    agents
                        .iter()
                        .find(|a| !a.exited && a.harness_session_id.as_deref() == Some(sid))
                        .cloned()
                });
                let use_facts: SeatUse = serde_json::from_value(s.clone()).unwrap_or_default();
                let seat = Seat {
                    name,
                    short,
                    session_id,
                    harness,
                    model: text(s, "model"),
                    model_basis: text(s, "model_basis"),
                    route: text(s, "route"),
                    started_at: text(s, "started_at"),
                    last_message_at: text(s, "last_message_at"),
                    cwd: text(s, "cwd"),
                    role: text(s, "role"),
                    project,
                    context_pct: s.get("context_pct").and_then(Value::as_i64),
                    rss_mb: s.get("rss_mb").and_then(Value::as_f64),
                    compactions: use_facts.compactions,
                    tokens: use_facts.tokens,
                    input_tokens: use_facts.input_tokens,
                    output_tokens: use_facts.output_tokens,
                    cache_read_tokens: use_facts.cache_read_tokens,
                    cache_write_tokens: use_facts.cache_write_tokens,
                    cost_cents: use_facts.cost_cents,
                    last_message: text(s, "last_message"),
                    last_prompt: text(s, "last_prompt"),
                    user_turns: s.get("user_turns").and_then(Value::as_i64),
                    progress: text(s, "progress"),
                    status,
                    status_age_s: s.get("age_s").and_then(Value::as_i64),
                    work,
                    local,
                };
                match leads.iter_mut().find(|l| l.name == lead) {
                    Some(group) => group.seats.push(seat),
                    None => leads.push(Lead {
                        name: lead,
                        seats: vec![seat],
                    }),
                }
            }
            leads.sort_by(|a, b| (a.name == NO_LEAD, &a.name).cmp(&(b.name == NO_LEAD, &b.name)));
            for lead in &mut leads {
                lead.seats.sort_by_key(|s| {
                    (
                        s.role.is_none(),
                        STATUS_ORDER.iter().position(|o| *o == s.status),
                        s.name.clone(),
                    )
                });
            }
            Machine {
                id,
                host,
                local: m["local"].as_bool().unwrap_or(false),
                fresh: m["fresh"].as_bool().unwrap_or(false),
                age_s: m["age_s"].as_i64().unwrap_or(0),
                verdict: text(m, "verdict"),
                cpu: m["cpu"].as_f64(),
                mem_used: m["mem_used"].as_f64(),
                cap: m["cap"].as_i64(),
                takes_work: m["takes_work"].as_bool().unwrap_or(false),
                owner: text(m, "owner"),
                display_name: text(m, "display_name"),
                lanes: serde_json::from_value(m["lanes"].clone()).unwrap_or_default(),
                leads,
            }
        })
        .collect();
    machines.sort_by(|a, b| (!a.local, &a.host).cmp(&(!b.local, &b.host)));
    Fleet {
        machines,
        notice: text(map, "notice")
            .or_else(|| text(map, "error").map(|e| format!("primary unreadable: {e}"))),
        seat_error: text(map, "seat_error"),
        measured_at,
    }
}

#[cfg(test)]
#[path = "tests/org_seats_tests.rs"]
pub mod tests;
