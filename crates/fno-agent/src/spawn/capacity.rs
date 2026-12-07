//! The learned capacity state: one JSON file per machine under
//! `<agents home>/capacity/`, written by the machine_watch tick, read by the
//! spawn gate, the probe, the lead beat, and the mux meter. The user's
//! `agents.max_live` stays the ceiling; the loop only LOWERS an effective cap
//! (AIMD: a sustained fleet CPU share breach cuts 25%, sustained calm decays
//! +1 per window) and decays it back. The share is the spawn gate's own
//! signal (`agents.max_fleet_cpu_share`), so the two never read the machine
//! two ways: a load average counts process churn and the user's own apps.
//! A missing or unreadable state file lowers nothing: every reader falls
//! back to the ceiling and says so.

use std::io;
use std::path::PathBuf;

use chrono::{DateTime, Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::machine_sample::MachineSample;
use crate::paths::AgentsHome;

/// Fleet CPU share above which a breach counts: half again over the spawn
/// gate's default ceiling of 0.5.
pub const DEFAULT_CUT_FLEET_SHARE: f64 = 0.75;
/// Sustained breach before a cut fires (the runaway hold).
pub const DEFAULT_CUT_HOLD_SECONDS: u64 = 600;
/// Each cut multiplies the effective cap by `1 - fraction`.
pub const DEFAULT_CUT_FRACTION: f64 = 0.25;
/// Fleet CPU share below which the machine counts as calm.
pub const DEFAULT_RAISE_FLEET_SHARE: f64 = 0.35;
/// Sustained calm before one +1 decay step.
pub const DEFAULT_RAISE_HOLD_SECONDS: u64 = 900;
/// The learned cap never drops below this unless the user sets a higher floor.
pub const DEFAULT_FLOOR: u32 = 1;
/// The reason an older first run stamped on a cap it guessed from the machine
/// budget. The reader treats it as no measurement.
const SEED_REASON: &str = "seeded from machine budget";
/// What every soft-cap refusal names to hold the learned cap up. The spawn
/// door's `--floor` writes the key.
/// What every soft refusal says about --force.
const FORCE_TAIL: &str =
    "For one spawn the user ordered: --force. It passes every soft limit and never the RAM floor.";
pub const MAX_LIVE_REMEDY: &str = "raise agents.max_live in ~/.fno/config.toml";
pub const FLOOR_REMEDY: &str = "fno agent spawn --floor N";

/// `[agents.capacity]` thresholds, defaults mirroring the runaway arm's band.
#[derive(Debug, Clone, Copy)]
pub struct CapacityThresholds {
    pub cut_share: f64,
    pub cut_hold_seconds: u64,
    pub cut_fraction: f64,
    pub raise_share: f64,
    pub raise_hold_seconds: u64,
    /// `[agents.capacity] floor`: the user's lower bound on the learned cap.
    pub floor: u32,
}

impl Default for CapacityThresholds {
    fn default() -> Self {
        Self {
            cut_share: DEFAULT_CUT_FLEET_SHARE,
            cut_hold_seconds: DEFAULT_CUT_HOLD_SECONDS,
            cut_fraction: DEFAULT_CUT_FRACTION,
            raise_share: DEFAULT_RAISE_FLEET_SHARE,
            raise_hold_seconds: DEFAULT_RAISE_HOLD_SECONDS,
            floor: DEFAULT_FLOOR,
        }
    }
}

/// The `[agents.capacity]` overrides, read through the same candidate chain
/// every agents key reads. A malformed or absent key keeps its default.
pub fn thresholds(cwd: &std::path::Path) -> CapacityThresholds {
    let read = |key: &str| crate::agents_config::config_lookup(cwd, &["agents", "capacity", key]);
    let float = |key: &str, default: f64| {
        read(key)
            .and_then(|v| v.as_float())
            .filter(|v| *v > 0.0)
            .unwrap_or(default)
    };
    let uint = |key: &str, default: u64| {
        read(key)
            .and_then(|v| v.as_integer())
            .map(|v| v as u64)
            .filter(|v| *v > 0)
            .unwrap_or(default)
    };
    CapacityThresholds {
        cut_share: float("cut_fleet_share", DEFAULT_CUT_FLEET_SHARE),
        cut_hold_seconds: uint("cut_hold_seconds", DEFAULT_CUT_HOLD_SECONDS),
        cut_fraction: read("cut_fraction")
            .and_then(|v| v.as_float())
            .filter(|v| *v > 0.0 && *v < 1.0)
            .unwrap_or(DEFAULT_CUT_FRACTION),
        raise_share: float("raise_fleet_share", DEFAULT_RAISE_FLEET_SHARE),
        raise_hold_seconds: uint("raise_hold_seconds", DEFAULT_RAISE_HOLD_SECONDS),
        floor: read("floor")
            .and_then(|v| v.as_integer())
            .filter(|v| *v > 0)
            .map_or(DEFAULT_FLOOR, |v| v.min(u32::MAX as i64) as u32),
    }
}

/// The one memory figure: RAM used plus swap used over RAM plus swap, written
/// by the tick and printed by the meter and the org overlay so the two can
/// never disagree. The compressor share alone read half full while RAM sat at
/// 85% and swap at 98%, so it stays a field, not the headline.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryFigure {
    pub used_fraction: f64,
    pub total_gb: f64,
    #[serde(default)]
    pub ram_used_gb: f64,
    #[serde(default)]
    pub swap_used_gb: f64,
    #[serde(default)]
    pub swap_total_gb: f64,
    pub compressor_occupied_gb: f64,
    pub compressor_stored_gb: f64,
}

impl MemoryFigure {
    /// The compressor-occupied share of physical RAM.
    pub fn compressor_fraction(&self) -> f64 {
        (self.compressor_occupied_gb / self.total_gb).clamp(0.0, 1.0)
    }
}

/// One provider quota window folded from the ledger.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WindowRow {
    pub window: String,
    pub used_tokens: u64,
    /// When the window refills: a 429-derived lock when one is armed, else
    /// the window boundary.
    pub reset_epoch: i64,
}

/// One `[[accounts.records]]` row folded into the state. `show = false`
/// keeps the row out of every gauge.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AccountRow {
    pub account: String,
    pub provider: String,
    pub billing: String,
    pub show: bool,
    pub windows: Vec<WindowRow>,
    /// Subscription only: the account's own token ceiling, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_tokens: Option<u64>,
    /// Metered only: calendar-month (UTC) spend in dollars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_usd: Option<f64>,
}

/// The persisted state. `over_since`/`calm_since` carry the AIMD streaks
/// across daemon restarts; `slots_learned` stays absent until the resources
/// phase teaches the learned heavy-job slot count.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CapacityState {
    pub ceiling: u32,
    pub effective: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots_learned: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over_since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calm_since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryFigure>,
    #[serde(default)]
    pub accounts: Vec<AccountRow>,
    /// Workers writing in the last ten minutes, each session once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers_live: Option<u64>,
    /// Live leads, counted apart from `workers_live`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leads_live: Option<u64>,
    pub updated_epoch: i64,
}

/// The cap answer the gate reads. `known = false` means no usable state: the
/// cap IS the ceiling and every rendering says so.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Effective {
    pub cap: usize,
    pub ceiling: usize,
    pub known: bool,
    pub reason: Option<String>,
    pub since: Option<i64>,
    /// Set when the user's floor holds the cap above what the loop learned.
    pub held: Option<FloorHold>,
    /// Set when this pass burst past `agents.max_live` on machine room.
    pub burst: bool,
}

/// The floor as configured and the learned cap it overrode.
#[derive(Debug, Clone, PartialEq)]
pub struct FloorHold {
    pub floor: usize,
    pub learned: usize,
}

impl Effective {
    /// The sentence fragment every refusal and receipt shares, so a display
    /// can never quote a cap the gate did not read.
    pub fn clause(&self) -> String {
        if self.burst {
            return format!(
                "burst cap {} past agents.max_live {} (CPU and RAM have room)",
                self.cap, self.ceiling
            );
        }
        if let Some(held) = self.held.as_ref().filter(|h| h.learned >= self.cap) {
            return format!(
                "effective cap {} of {} (at agents.capacity.floor {})",
                self.cap, self.ceiling, held.floor
            );
        }
        if let Some(held) = &self.held {
            return format!(
                "effective cap {} of {} (held at agents.capacity.floor {}, learned {})",
                self.cap, self.ceiling, held.floor, held.learned
            );
        }
        match self.known {
            true => match (&self.reason, self.since) {
                (Some(reason), Some(since)) => format!(
                    "effective cap {} of {} ({} since {})",
                    self.cap,
                    self.ceiling,
                    reason,
                    render_clock(since)
                ),
                _ if self.cap >= self.ceiling => format!("effective cap {}", self.cap),
                _ => format!("effective cap {} of {}", self.cap, self.ceiling),
            },
            false => format!(
                "max_live {} (effective cap unknown, using ceiling)",
                self.ceiling
            ),
        }
    }

    /// The cap the loop learned, with the floor stripped off.
    fn learned_cap(&self) -> usize {
        self.held.as_ref().map_or(self.cap, |h| h.learned)
    }

    /// The line every soft-cap refusal prints so the reader knows the number
    /// is not theirs and how to lift it. `None` at the ceiling: no lift exists.
    pub fn override_hint(&self) -> Option<String> {
        (self.cap < self.ceiling).then(|| {
            format!(
                "spawn-gate: the learned cap is {}; the user's agents.max_live is {}. To hold \
                 the cap at N or above: {FLOOR_REMEDY}. {FORCE_TAIL}",
                self.learned_cap(),
                self.ceiling
            )
        })
    }

    /// The hint for a refusal on the slot axis: below the ceiling the floor
    /// hint, at it the step that raises `agents.max_live`.
    pub fn slot_hint(&self) -> String {
        self.override_hint().unwrap_or_else(|| {
            format!(
                "spawn-gate: the cap is the user's agents.max_live, {}. To raise it: \
                 {MAX_LIVE_REMEDY}. {FORCE_TAIL} Past it, one spawn a minute admits while the \
                 CPU hold and the RAM floor read room.",
                self.ceiling
            )
        })
    }

    pub fn eprint_slot_hint(&self) {
        eprintln!("{}", self.slot_hint());
    }

    /// Prints [`Self::override_hint`] on stderr when there is one.
    pub fn eprint_hint(&self) {
        if let Some(hint) = self.override_hint() {
            eprintln!("{hint}");
        }
    }

    /// Adds the keys a slot refusal receipt carries beside its `max_live`:
    /// the learned cap, the ceiling and, below the ceiling, the remedy.
    pub fn annotate(&self, receipt: &mut Value) {
        receipt["learned_cap"] = serde_json::json!(self.learned_cap());
        receipt["ceiling"] = serde_json::json!(self.ceiling);
        if self.cap < self.ceiling {
            receipt["remedy"] = serde_json::json!(FLOOR_REMEDY);
        } else if receipt["axis"] != "fleet_cpu_share" {
            receipt["remedy"] = serde_json::json!(MAX_LIVE_REMEDY);
        }
    }
}

/// The remedy a refused native launch line shows. A native line has no
/// `--force`, so a slot refusal (its receipt carries `ceiling`) also names the
/// spawn form that does.
pub fn native_remedy(remedy: &str, receipt: Option<&Value>) -> String {
    match receipt.is_some_and(|r| r.get("ceiling").is_some()) {
        true => format!(
            "{remedy}. For one launch the user ordered: fno agent spawn --force NAME PAYLOAD"
        ),
        false => remedy.to_string(),
    }
}

/// [`effective`] against the ambient home, and the ceiling when the process
/// has none: the gate reads this, so an undeclared-root test process takes
/// the ceiling fallback instead of panicking on the home resolution.
pub fn effective_from_env(ceiling: usize, floor: usize) -> Effective {
    match crate::paths::AgentsHome::from_env_opt() {
        Some(home) => effective(&home, ceiling, floor),
        None => Effective {
            cap: ceiling,
            ceiling,
            ..Default::default()
        },
    }
}

/// [`effective_from_env`] with the ceiling and the floor read from the config
/// at `cwd`: the one-line reader for callers that hold no ceiling already.
pub fn effective_for(cwd: &std::path::Path) -> Effective {
    effective_from_env(
        crate::agents_config::max_live(cwd) as usize,
        thresholds(cwd).floor as usize,
    )
}

/// The state file: per machine, keyed by the stable platform id when the machine
/// has one (a hostname moves under a roaming laptop; the platform id does
/// not), hostname as the fallback.
pub fn state_path(home: &AgentsHome) -> PathBuf {
    let key = crate::claims::machine_id();
    let key = if key.is_empty() {
        crate::claims::hostname()
    } else {
        key
    };
    let key = if key.is_empty() {
        "unknown-host".to_string()
    } else {
        key
    };
    home.root().join("capacity").join(format!("{key}.json"))
}

/// The persisted state, `None` when missing or unreadable. A reader never
/// repairs a broken file: the next tick's write does.
pub fn read_state(home: &AgentsHome) -> Option<CapacityState> {
    let raw = std::fs::read_to_string(state_path(home)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// The learned cap when the loop measured it below the ceiling. A seed guess,
/// or a cap that sat at an older and lower ceiling, is no measurement: it
/// follows the ceiling, so a raised `agents.max_live` binds at once.
fn measured_cut(state: &CapacityState) -> Option<u32> {
    (state.effective < state.ceiling && state.reason.as_deref() != Some(SEED_REASON))
        .then_some(state.effective)
}

/// The cap answer for this machine: the learned effective cap raised to the
/// user's floor and clamped under the given ceiling, or the ceiling itself
/// when no usable state exists. The reader applies the floor itself so a
/// floor set between two ticks binds at once.
pub fn effective(home: &AgentsHome, ceiling: usize, floor: usize) -> Effective {
    let ceiling = ceiling.max(1);
    match read_state(home) {
        Some(state) if state.effective >= 1 => {
            let learned = measured_cut(&state).map_or(ceiling, |cut| (cut as usize).min(ceiling));
            let floor_cap = floor.min(ceiling);
            let cap = learned.max(floor_cap);
            let known = cap < ceiling || state.reason.is_some();
            Effective {
                cap,
                ceiling,
                known,
                reason: state.reason,
                since: state.since,
                // A tick and a cut both write the floor into the state, so a
                // cap sitting on a user floor is held even when learned equals it.
                held: (floor > DEFAULT_FLOOR as usize && cap == floor_cap)
                    .then_some(FloorHold { floor, learned }),
                burst: false,
            }
        }
        _ => Effective {
            cap: ceiling,
            ceiling,
            ..Default::default()
        },
    }
}

/// Local wall clock for a `since` stamp, "21:40" style.
fn render_clock(epoch: i64) -> String {
    Local
        .timestamp_opt(epoch, 0)
        .single()
        .map(|t: DateTime<Local>| t.format("%H:%M").to_string())
        .unwrap_or_else(|| "unknown".into())
}

/// One AIMD step from a tick's sample and the fleet CPU share the same tick
/// read. Seeds the state at the ceiling on first run, folds the memory
/// figure and the account windows, and persists the result. An unreadable
/// share (`None`) moves no streak and no cap.
pub fn feed(
    sample: &MachineSample,
    fleet_share: Option<f64>,
    cwd: &std::path::Path,
    home: &AgentsHome,
    now_epoch: i64,
) -> io::Result<CapacityState> {
    let ceiling = crate::agents_config::max_live(cwd);
    let thresholds = thresholds(cwd);
    let mut state = read_state(home).unwrap_or_else(|| seed(ceiling, now_epoch));
    if measured_cut(&state).is_none() {
        state.effective = ceiling;
        state.reason = None;
        state.since = None;
    }
    state.ceiling = ceiling;
    if let Some(next) = fleet_share.and_then(|share| step(&state, share, &thresholds, now_epoch)) {
        state = next;
    }
    // The file the mux meter reads agrees with the reader within one tick.
    state.effective = state.effective.max(thresholds.floor.min(ceiling));
    state.memory = memory_figure(sample);
    state.workers_live = sample.workers;
    state.leads_live = sample.leads;
    state.accounts = fold_accounts(cwd, home, ledger_rows(cwd, home), now_epoch);
    state.updated_epoch = now_epoch;
    write_state(home, &state)?;
    Ok(state)
}

/// First run: the cap starts at the ceiling. Only a measured breach lowers it.
fn seed(ceiling: u32, now_epoch: i64) -> CapacityState {
    CapacityState {
        ceiling,
        effective: ceiling.max(1),
        reason: None,
        since: None,
        slots_learned: None,
        over_since: None,
        calm_since: None,
        memory: None,
        accounts: Vec::new(),
        workers_live: None,
        leads_live: None,
        updated_epoch: now_epoch,
    }
}

/// The verdict step: breach held long enough cuts 25% (never under the
/// floor, and no cut at all once the cap sits on it), calm held
/// long enough adds 1 (never over the ceiling), the middle band resets both
/// streaks. The streak bookkeeping is ALWAYS updated in the returned state
/// (a pre-threshold sample arms the clock; discarding it would restart the
/// hold every tick and AIMD would never fire from natural ticks); the cap
/// itself only moves on a threshold event. `None` on a share that is no
/// reading (not finite or negative).
fn step(
    state: &CapacityState,
    share: f64,
    t: &CapacityThresholds,
    now_epoch: i64,
) -> Option<CapacityState> {
    if !share.is_finite() || share < 0.0 {
        return None;
    }
    let mut next = state.clone();
    if share > t.cut_share {
        let over = state.over_since.unwrap_or(now_epoch);
        next.over_since = Some(over);
        next.calm_since = None;
        if now_epoch - over >= t.cut_hold_seconds as i64 && state.effective > t.floor {
            let cut = ((state.effective as f64) * (1.0 - t.cut_fraction)).floor() as u32;
            next.effective = cut.max(t.floor);
            next.reason = Some("CPU-bound".into());
            next.since = Some(now_epoch);
            next.over_since = None;
        }
        return Some(next);
    }
    if share < t.raise_share {
        let calm = state.calm_since.unwrap_or(now_epoch);
        next.calm_since = Some(calm);
        next.over_since = None;
        if now_epoch - calm >= t.raise_hold_seconds as i64 && state.effective < state.ceiling {
            next.effective = state.effective + 1;
            next.reason = None;
            next.since = None;
            next.calm_since = None;
        }
        return Some(next);
    }
    next.over_since = None;
    next.calm_since = None;
    Some(next)
}

pub(crate) fn memory_figure(sample: &MachineSample) -> Option<MemoryFigure> {
    let total = sample.total_mem_gb?;
    let occupied = sample.compressor_gb?;
    if total <= 0.0 {
        return None;
    }
    // No RAM-used reading (a Linux host): the compressor share stands in.
    let ram_used = sample.ram_used_gb.unwrap_or(occupied);
    let swap_used = sample.swap_used_gb.unwrap_or(0.0).max(0.0);
    let swap_total = sample.swap_total_gb.unwrap_or(0.0).max(swap_used);
    Some(MemoryFigure {
        used_fraction: ((ram_used + swap_used) / (total + swap_total)).clamp(0.0, 1.0),
        total_gb: total,
        ram_used_gb: ram_used,
        swap_used_gb: swap_used,
        swap_total_gb: swap_total,
        compressor_occupied_gb: occupied,
        compressor_stored_gb: sample.compressed_gb.unwrap_or(0.0),
    })
}

/// The global ledger (`~/.fno/ledger.json` by default,
/// `config.paths.ledger_json` when the install moves it), `[]` when missing
/// or unreadable: the fold answers from whatever the ledger holds and never
/// invents tokens.
fn ledger_rows(cwd: &std::path::Path, home: &AgentsHome) -> Vec<Value> {
    let configured = crate::agents_config::config_lookup(cwd, &["paths", "ledger_json"])
        .and_then(|v| v.as_str().map(PathBuf::from));
    let path = configured.unwrap_or_else(|| {
        let root = home
            .root()
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(".fno"));
        crate::state_layout::place(&root, "ledger.json")
    });
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Value>(&raw)
        .ok()
        .and_then(|v| v.get("entries").and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

/// One `[[accounts.records]]` row the fold can use. The billing fields are
/// optional config: a record that names none folds nothing. `route_model` is
/// the model side of the route (`glm-5.3` from `zai/glm-5.3`), the key the
/// ledger's own model ids match against.
#[derive(Debug, Clone)]
pub(crate) struct AccountRecord {
    pub id: String,
    pub provider: String,
    pub route_model: String,
    pub billing: String,
    pub show: bool,
    pub windows: Vec<String>,
    pub limit_tokens: Option<u64>,
    pub reset_timezone: Option<String>,
}

/// `[[accounts.records]]` merged across the config layers by the accounts
/// loader's one reader, so a local record replaces a global one by id. A
/// duplicate id inside one file keeps its first record.
pub(crate) fn account_records(cwd: &std::path::Path) -> Vec<AccountRecord> {
    let mut out: Vec<AccountRecord> = Vec::new();
    for rec in &crate::accounts::records::raw_records(None, cwd) {
        let Some(id) = rec.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        if out.iter().any(|known| known.id == id) {
            continue;
        }
        // A record may name its route (provider/model) or skip it: an
        // OAuth entry identifies its account without the model axis. A
        // route-less record folds no tokens (no provider to match), but
        // it stays in the state so the config is never silently dropped.
        let (provider, route_model) = match rec.get("route").and_then(|v| v.as_str()) {
            Some(route) => match route.split_once('/') {
                Some((p, m)) if !p.is_empty() => (p, m),
                _ => continue,
            },
            None => ("", ""),
        };
        let billing = rec
            .get("billing")
            .and_then(|v| v.as_str())
            .unwrap_or("subscription");
        if billing != "subscription" && billing != "metered" {
            continue;
        }
        let windows: Vec<String> = rec
            .get("windows")
            .and_then(toml::Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|v| v.as_str())
                    .filter(|w| *w == "5h" || *w == "weekly")
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        out.push(AccountRecord {
            id: id.to_string(),
            provider: provider.to_string(),
            route_model: route_model.to_string(),
            billing: billing.to_string(),
            show: rec
                .get("show")
                .and_then(toml::Value::as_bool)
                .unwrap_or(true),
            windows: match billing {
                "subscription" => windows,
                _ => Vec::new(),
            },
            limit_tokens: rec
                .get("limit_tokens")
                .and_then(toml::Value::as_integer)
                .map(|v| v as u64),
            reset_timezone: rec
                .get("reset_timezone")
                .and_then(|v| v.as_str())
                .map(str::to_string),
        });
    }
    out
}

/// Tokens per provider per window, folded from the ledger's own totals. The
/// ledger carries no account axis, so several records sharing one provider
/// each show the provider fold, never an invented split.
pub(crate) fn fold_windows(
    records: &[AccountRecord],
    ledger: &[Value],
    snapshot: Option<&crate::provider_cap::CapSnapshot>,
    now_epoch: i64,
) -> Vec<AccountRow> {
    records
        .iter()
        .map(|rec| {
            let rows = match rec.billing.as_str() {
                "subscription" => rec
                    .windows
                    .iter()
                    .map(|window| {
                        let zone = rec.reset_timezone.as_deref();
                        let since = window_end(window, zone, now_epoch) - window_len(window);
                        WindowRow {
                            window: window.clone(),
                            used_tokens: ledger_tokens(ledger, rec, since),
                            // A 429 lock beats a computed boundary: the
                            // provider already said when the lane refills.
                            reset_epoch: snapshot_reset(snapshot, &rec.provider)
                                .unwrap_or_else(|| window_end(window, zone, now_epoch)),
                        }
                    })
                    .collect(),
                _ => Vec::new(),
            };
            AccountRow {
                account: rec.id.clone(),
                provider: rec.provider.clone(),
                billing: rec.billing.clone(),
                show: rec.show,
                windows: rows,
                limit_tokens: rec.limit_tokens,
                spend_usd: match rec.billing.as_str() {
                    "metered" => Some(ledger_spend(ledger, rec, now_epoch)),
                    _ => None,
                },
            }
        })
        .collect()
}

/// A 429-derived lock beats a computed boundary: the provider already said
/// when the lane refills.
fn snapshot_reset(
    snapshot: Option<&crate::provider_cap::CapSnapshot>,
    provider: &str,
) -> Option<i64> {
    snapshot.and_then(|snap| {
        snap.lanes.iter().find_map(|lane| {
            (lane.provider == provider)
                .then_some(lane.reset_epoch)
                .flatten()
        })
    })
}

/// Window end: the 5h block boundary, or next Monday 00:00 in the record's
/// reset timezone (UTC when the record names none or an unknown zone).
fn window_end(window: &str, zone: Option<&str>, now_epoch: i64) -> i64 {
    match window {
        "5h" => {
            let period = 5 * 3600;
            let start = now_epoch.div_euclid(period) * period;
            start + period
        }
        "weekly" => {
            use chrono::Datelike;
            let zone = zone
                .and_then(|name| name.parse::<chrono_tz::Tz>().ok())
                .unwrap_or(chrono_tz::UTC);
            let now = Utc
                .timestamp_opt(now_epoch, 0)
                .single()
                .unwrap_or_else(Utc::now)
                .with_timezone(&zone);
            let add_days = 7 - now.weekday().num_days_from_monday();
            now.date_naive()
                .and_hms_opt(0, 0, 0)
                .and_then(|midnight| midnight.and_local_timezone(zone).single())
                .map(|midnight| midnight + chrono::Duration::days(add_days as i64))
                .map(|reset| reset.timestamp())
                .unwrap_or_else(|| now_epoch + 7 * 3600)
        }
        _ => now_epoch + 3600,
    }
}

fn window_len(window: &str) -> i64 {
    match window {
        "5h" => 5 * 3600,
        "weekly" => 7 * 24 * 3600,
        _ => 3600,
    }
}

/// Ledger tokens whose provider matches, summed per window row. The ledger
/// has no account axis; the model's route prefix is the provider.
/// The ledger row against the record. Rows that name their provider
/// (`provider` / `provider_id`) match on it exactly - two accounts sharing a
/// model prefix then never attribute each other's rows. Rows without a
/// provider field fall to the model id: the BARE id (`glm-5.3-flash[1m]`,
/// `claude-opus-5-5`) against the route's model side, by prefix (`glm-5.3`
/// matches `glm-5.3-flash[1m]`); a model carrying the provider prefix
/// (`zai/glm-5.3-flash`) strips it first.
fn row_matches_record(row: &Value, rec: &AccountRecord) -> bool {
    for key in ["provider", "provider_id"] {
        if let Some(provider) = row.get(key).and_then(Value::as_str) {
            if !provider.is_empty() {
                return provider == rec.provider;
            }
        }
    }
    let Some(model) = row.get("model").and_then(Value::as_str) else {
        return false;
    };
    let bare = model.split_once('/').map(|(_, m)| m).unwrap_or(model);
    !rec.route_model.is_empty() && bare.starts_with(&rec.route_model)
}

fn ledger_tokens(ledger: &[Value], rec: &AccountRecord, since_epoch: i64) -> u64 {
    ledger
        .iter()
        .filter(|row| row_matches_record(row, rec))
        .filter(|row| row_started_after(row, since_epoch))
        .filter_map(|row| row.get("tokens_total").and_then(Value::as_u64))
        .sum()
}

fn ledger_spend(ledger: &[Value], rec: &AccountRecord, now_epoch: i64) -> f64 {
    ledger
        .iter()
        .filter(|row| row_matches_record(row, rec))
        .filter(|row| row_started_after(row, month_start(now_epoch)))
        .filter_map(|row| {
            crate::model_price::per_run_cost(row.get("usage_basis"), row.get("cost_usd"))
                .and_then(Value::as_f64)
        })
        .sum()
}

/// Rows whose work started inside the current calendar month (UTC): the
/// widest window any gauge shows.
fn month_start(now_epoch: i64) -> i64 {
    use chrono::Datelike;
    let now: DateTime<Utc> = Utc.timestamp_opt(now_epoch, 0).single().unwrap_or_default();
    now.date_naive()
        .with_day(1)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|dt| dt.and_utc().timestamp())
        .unwrap_or(0)
}

fn row_started_after(row: &Value, since_epoch: i64) -> bool {
    match row
        .get("started")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
    {
        Some(ts) => ts.timestamp() >= since_epoch,
        None => true,
    }
}

fn fold_accounts(
    cwd: &std::path::Path,
    home: &AgentsHome,
    ledger: Vec<Value>,
    now_epoch: i64,
) -> Vec<AccountRow> {
    let records = account_records(cwd);
    if records.is_empty() {
        return Vec::new();
    }
    let snapshot = crate::provider_cap::read_persisted_snapshot(home);
    fold_windows(&records, &ledger, snapshot.as_ref(), now_epoch)
}

/// The write the tick owns: tmp file, rename, the same pattern the provider
/// cap snapshot persists with.
pub(crate) fn write_state(home: &AgentsHome, state: &CapacityState) -> io::Result<()> {
    let path = state_path(home);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(state)?)?;
    std::fs::rename(&tmp, &path)
}

#[cfg(test)]
#[path = "capacity_tests.rs"]
mod tests;
