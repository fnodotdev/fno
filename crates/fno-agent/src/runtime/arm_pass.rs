//! CPU accounting and fair admission for daemon background passes.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub(crate) mod served;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    Wake,
    ExactBackground,
    Background,
}

pub(crate) fn lane(name: &str) -> Lane {
    match name {
        "mail_arm" | "mail_handover" | "worker_wake" | "lead_wake" | "codex_watch"
        | "ci_cadence" | "watch_expiry" | "help_router" | "notice_route" | "first_check"
        | "spawn_watch" | "prompt_wait" | "headless_exit" | "schedule_fire" | "pane_loop"
        | "backlog_share" | "lease_heartbeat" | "battery_save" | "trust_sweep"
        | "terminal_stop" | "scrape" | "tool_activity" | "liveness_sweep" | "build_marks" => {
            Lane::Wake
        }
        "board_render_arm" | "usage_report" | "usage_events" | "eval_events" | "otlp_export"
        | "evals_labels" | "evals_traces" | "lead_eval" => Lane::Background,
        // Unknown arms retain exact reads until their effects have been reviewed.
        _ => Lane::ExactBackground,
    }
}

#[derive(Clone)]
pub(crate) struct Context(std::sync::Arc<PassCost>);

struct PassCost {
    name: &'static str,
    interval: Duration,
    cpu: std::sync::atomic::AtomicU64,
    launches: std::sync::atomic::AtomicU64,
}

thread_local! {
    static CURRENT: RefCell<Option<Context>> = const { RefCell::new(None) };
}

pub(crate) fn note_launch() {
    CURRENT.with(|current| {
        if let Some(context) = current.borrow().as_ref() {
            context
                .0
                .launches
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    });
}

#[cfg(test)]
pub(crate) fn current_launches() -> Option<u64> {
    CURRENT.with(|current| {
        current.borrow().as_ref().map(|context| {
            context
                .0
                .launches
                .load(std::sync::atomic::Ordering::Relaxed)
        })
    })
}

pub(crate) fn launches_for(name: &str) -> Option<u64> {
    CURRENT
        .with(|current| {
            current
                .borrow()
                .as_ref()
                .filter(|context| context.0.name == name)
                .map(|context| {
                    context
                        .0
                        .launches
                        .load(std::sync::atomic::Ordering::Relaxed)
                })
        })
        .or_else(|| {
            rows()
                .into_iter()
                .find(|row| row.name == name)
                .map(|row| row.launches)
        })
}

pub(crate) fn current_lane() -> Option<Lane> {
    CURRENT.with(|current| {
        current
            .borrow()
            .as_ref()
            .map(|context| lane(context.0.name))
    })
}

pub(crate) fn inherit_work<F: FnOnce() -> R, R>(work: F) -> impl FnOnce() -> R {
    let context = Pass::capture();
    move || {
        let _pass = context.map(Pass::inherit);
        work()
    }
}

/// Water filling preserves small demands and divides the remainder equally.
pub(crate) fn shares(demand: &[f64], budget: f64) -> Vec<f64> {
    let mut rows: Vec<(f64, Option<f64>)> = demand.iter().map(|&ask| (ask, None)).collect();
    let mut left = budget.max(0.0);
    loop {
        let pending = rows.iter().filter(|(_, share)| share.is_none()).count();
        if pending == 0 {
            break;
        }
        let equal = left / pending as f64;
        let has_small = rows
            .iter()
            .any(|(ask, share)| share.is_none() && *ask <= equal);
        for (ask, share) in &mut rows {
            if share.is_none() && (!has_small || *ask <= equal) {
                let allocated = if has_small { (*ask).max(0.0) } else { equal };
                *share = Some(allocated);
                left = (left - allocated).max(0.0);
            }
        }
    }
    rows.into_iter()
        .map(|(_, share)| share.unwrap_or(0.0))
        .collect()
}

#[derive(Clone)]
pub(crate) struct Arm {
    pub name: &'static str,
    pub interval: Duration,
    pub cpu_ns: u64,
    pub launches: u64,
    pub total_launches: u64,
    pub cost_ns: u64,
    pub ended: Instant,
    /// When the newest pass finished, whatever it cost. `ended` skips the cheap ones.
    pub last_pass: Instant,
}

fn ledger() -> &'static Mutex<BTreeMap<&'static str, Arm>> {
    static LEDGER: OnceLock<Mutex<BTreeMap<&'static str, Arm>>> = OnceLock::new();
    LEDGER.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub(crate) fn rows() -> Vec<Arm> {
    ledger()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect()
}

pub(crate) fn admit_on(name: &'static str, home: &crate::paths::AgentsHome) -> bool {
    if admit(name) {
        return true;
    }
    static SKIPS: OnceLock<Mutex<BTreeMap<&'static str, Instant>>> = OnceLock::new();
    let row = rows().into_iter().find(|row| row.name == name);
    // A wake job asked before its interval has passed is early, not held.
    if row.as_ref().is_some_and(|row| {
        lane(name) == Lane::Wake && wake_gap(name, row.interval, row.cost_ns) <= row.interval
    }) {
        return false;
    }
    let interval = row.map_or(Duration::from_secs(60), |row| row.interval);
    let mut skips = SKIPS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if skips
        .get(name)
        .is_none_or(|last| last.elapsed() >= interval)
    {
        skips.insert(name, Instant::now());
        let journal = crate::loop_runtime::Journal::new_raw(
            home.events_jsonl(),
            crate::daemon::global_events_path(home),
        );
        crate::tick_ledger::emit_tick(
            &journal,
            name,
            crate::tick_ledger::SCHED_DAEMON,
            0,
            Some("cpu_budget"),
            None,
            interval.as_secs(),
        );
    }
    false
}

fn deadline_protected(name: &str) -> bool {
    matches!(name, "lead_wake" | "lead_settle" | "mail_arm" | "arm_watch")
}

pub(crate) fn admit(name: &'static str) -> bool {
    if deadline_protected(name) {
        return true;
    }
    if lane(name) == Lane::Wake {
        return rows()
            .iter()
            .find(|row| row.name == name)
            .is_none_or(|row| row.ended.elapsed() >= wake_gap(name, row.interval, row.cost_ns));
    }
    gaps()
        .into_iter()
        .find(|(arm, _, _)| *arm == name)
        .is_none_or(|(_, _, gap)| {
            rows()
                .iter()
                .find(|row| row.name == name)
                .is_none_or(|row| row.ended.elapsed() >= gap)
        })
}

pub(crate) fn gaps() -> Vec<(&'static str, Duration, Duration)> {
    let rows = rows();
    let background: Vec<_> = rows
        .iter()
        .filter(|row| lane(row.name) != Lane::Wake && !deadline_protected(row.name))
        .collect();
    let demands: Vec<_> = background
        .iter()
        .map(|row| row.cost_ns as f64 / 1e9 / row.interval.as_secs_f64().max(1.0))
        .collect();
    let allocation = shares(&demands, background_budget());
    let mut slowed: Vec<_> = rows
        .iter()
        .filter(|row| lane(row.name) == Lane::Wake && !deadline_protected(row.name))
        .filter_map(|row| {
            let gap = wake_gap(row.name, row.interval, row.cost_ns);
            (gap > row.interval).then_some((row.name, row.interval, gap))
        })
        .collect();
    slowed.extend(
        background
            .iter()
            .zip(allocation)
            .filter_map(|(arm, rate)| {
                if arm.cost_ns == 0 || rate <= 0.0 {
                    return None;
                }
                let gap = gap_for(arm.name, arm.interval, arm.cost_ns, rate);
                (gap > arm.interval).then_some((arm.name, arm.interval, gap))
            })
            .collect::<Vec<_>>(),
    );
    slowed
}

// Wake jobs keep their normal cadence until a pass spends more than its
// 0.1-core allowance. The cooldown charges child launches as well as CPU.
fn wake_gap(name: &str, interval: Duration, cost_ns: u64) -> Duration {
    let gap = interval.max(Duration::from_secs_f64(cost_ns as f64 / 1e9 / 0.1));
    ceiling(name, interval).map_or(gap, |longest| gap.min(longest))
}

/// The longest a slowed job waits where someone waits on it, whatever its
/// last pass cost: one costly pass otherwise switches it off for hours. `None`
/// leaves the gap to the job's share.
fn ceiling(name: &str, interval: Duration) -> Option<Duration> {
    const MINUTE: Duration = Duration::from_secs(60);
    let longest = match name {
        "ci_tier" | "merge_queue" => interval.saturating_mul(2),
        // These carry questions and answers to and from the user.
        "attention_arm" | "question_stamp" | "question_probe" | "question_judge"
        | "question_sweep" => MINUTE,
        // The idle alarm fires at two hours.
        "pr_idle" => 120 * MINUTE,
        // A finished session's row waits here. The gc stage's own launch
        // count is cut (prefetch_open_pr_reads batches by repo identity,
        // not by the raw cwd every worktree already differs on), so a
        // pass every 600s fits the 0.40-core target.
        "retirement_sweep" | "roster_sweep" => 10 * MINUTE,
        // The low-disk check and the hourly build cap run in this pass.
        "worktree_sweep" => 120 * MINUTE,
        "park_sweep" => 30 * MINUTE,
        // A runaway, a full account, a lost worker or a red main waits here.
        "machine_watch" => 15 * MINUTE,
        // Other machines call this one offline after 5 minutes without a beat.
        "fleet_touch" => 4 * MINUTE,
        "provider_cap_commands" | "node_liveness" | "slot_cutover" | "main_revert" => 10 * MINUTE,
        _ if lane(name) == Lane::Wake => MINUTE,
        _ => return None,
    };
    Some(longest.max(interval))
}

/// The shortest wait of a job nobody waits on. It keeps its share of the
/// budget and leaves it unspent, which pays for the ceilings. A longer
/// interval would not: [`shares`] would hand the difference to other jobs.
fn rest(name: &str) -> Duration {
    match name {
        "lead_eval" => Duration::from_secs(2 * 3_600),
        _ => Duration::ZERO,
    }
}

fn gap_for(name: &str, interval: Duration, cost_ns: u64, rate: f64) -> Duration {
    let gap = Duration::from_secs_f64(cost_ns as f64 / 1e9 / rate).max(rest(name));
    ceiling(name, interval).map_or(gap, |longest| gap.min(longest))
}

pub(crate) struct Gate {
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    _pass: Option<Pass>,
}

impl Gate {
    pub(crate) fn new(
        flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
        name: &'static str,
        interval: Duration,
    ) -> Self {
        Self {
            flag,
            _pass: Some(Pass::enter(name, interval)),
        }
    }

    pub(crate) fn flag_only(flag: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        Self { flag, _pass: None }
    }
}

pub(crate) async fn measured<F: std::future::Future>(
    name: &'static str,
    interval: Duration,
    future: F,
) -> F::Output {
    let mut future = Box::pin(future);
    let context = Context(std::sync::Arc::new(PassCost::start(name, interval)));
    std::future::poll_fn(|cx| {
        let _pass = Pass::inherit(context.clone());
        future.as_mut().poll(cx)
    })
    .await
}

impl Drop for Gate {
    fn drop(&mut self) {
        drop(self._pass.take());
        self.flag.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

pub(crate) type CpuReading = (
    Instant,
    u64,
    u64,
    BTreeMap<&'static str, u64>,
    BTreeMap<&'static str, u64>,
);

pub(crate) fn cpu_window() -> Option<(CpuReading, CpuReading)> {
    static SAMPLES: OnceLock<Mutex<std::collections::VecDeque<CpuReading>>> = OnceLock::new();
    let mut samples = SAMPLES
        .get_or_init(|| Mutex::new(std::collections::VecDeque::new()))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let now = Instant::now();
    if samples
        .back()
        .is_none_or(|sample| now.duration_since(sample.0) >= Duration::from_secs(30))
    {
        let (process, children) = crate::reader_cost::cpu_split_ns(std::process::id())?;
        let jobs = rows();
        samples.push_back((
            now,
            process,
            children,
            jobs.iter().map(|row| (row.name, row.cpu_ns)).collect(),
            jobs.iter()
                .map(|row| (row.name, row.total_launches))
                .collect(),
        ));
        prune_cpu_window(&mut samples, now);
    }
    Some((samples.front()?.clone(), samples.back()?.clone()))
}

fn prune_cpu_window(samples: &mut std::collections::VecDeque<CpuReading>, now: Instant) {
    while samples.len() > 1
        && samples
            .front()
            .is_some_and(|sample| now.duration_since(sample.0) > Duration::from_secs(600))
    {
        samples.pop_front();
    }
}

fn background_budget() -> f64 {
    let Some((first, last)) = cpu_window() else {
        return 0.08;
    };
    let elapsed = last.0.duration_since(first.0).as_secs_f64();
    if elapsed <= 0.0 {
        return 0.08;
    }
    let background: u64 = last
        .3
        .iter()
        .filter(|(name, _)| lane(name) != Lane::Wake)
        .map(|(name, cpu)| cpu.saturating_sub(first.3.get(name).copied().unwrap_or(0)))
        .sum();
    let other = last
        .1
        .saturating_sub(first.1)
        .saturating_sub(background)
        .saturating_add(last.2.saturating_sub(first.2)) as f64
        / 1e9
        / elapsed;
    (0.40 - other).max(0.08)
}

pub(crate) fn thread_cpu_ns() -> Option<u64> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        // SAFETY: timespec contains only integers; clock_gettime receives a
        // live pointer to the complete writable structure.
        let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
        // SAFETY: CLOCK_THREAD_CPUTIME_ID is a supported clock on these
        // platforms and ts remains valid for the synchronous call.
        let ok = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
        (ok == 0).then(|| {
            (ts.tv_sec as u64)
                .saturating_mul(1_000_000_000)
                .saturating_add(ts.tv_nsec as u64)
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// The calling thread's cpu plus the cpu its pass has inherited from
/// workers so far. `Pass::inherit` workers add their thread time to the
/// pass counter when their thread ends, so a stage that joins workers
/// sees their time in this total. A caller without a cpu clock starts
/// from `None`, and [`cpu_ms_since`] reads a missing clock as 0.
pub(crate) fn stage_cpu_ns() -> Option<u64> {
    let own = thread_cpu_ns()?;
    let inherited = CURRENT.with(|current| {
        current
            .borrow()
            .as_ref()
            .map(|context| context.0.cpu.load(std::sync::atomic::Ordering::Relaxed))
    });
    Some(own.saturating_add(inherited.unwrap_or(0)))
}

/// Milliseconds of cpu since `start`, for a stage or part clock. A missing
/// clock on either side reads 0: the row then carries the wall ms alone.
pub(crate) fn cpu_ms_since(start: Option<u64>) -> u64 {
    start
        .zip(stage_cpu_ns())
        .map(|(start, end)| end.saturating_sub(start) / 1_000_000)
        .unwrap_or(0)
}

pub(crate) struct Pass {
    context: Context,
    started: Option<u64>,
    previous: Option<Context>,
}

impl Pass {
    pub(crate) fn capture() -> Option<Context> {
        CURRENT.with(|current| current.borrow().clone())
    }

    pub(crate) fn inherit(context: Context) -> Self {
        Self {
            started: thread_cpu_ns(),
            previous: CURRENT.with(|current| current.replace(Some(context.clone()))),
            context,
        }
    }

    pub(crate) fn enter(name: &'static str, interval: Duration) -> Self {
        Self::inherit(Context(std::sync::Arc::new(PassCost::start(
            name, interval,
        ))))
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        CURRENT.with(|current| current.replace(self.previous.take()));
        if let Some(cpu) = self
            .started
            .zip(thread_cpu_ns())
            .map(|(start, end)| end.saturating_sub(start))
        {
            self.context
                .0
                .cpu
                .fetch_add(cpu, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

impl PassCost {
    fn start(name: &'static str, interval: Duration) -> Self {
        let pass = Self {
            name,
            interval,
            launches: std::sync::atomic::AtomicU64::new(0),
            cpu: std::sync::atomic::AtomicU64::new(0),
        };
        served::started(&pass);
        pass
    }
}

impl Drop for PassCost {
    fn drop(&mut self) {
        let cpu = *self.cpu.get_mut();
        let mut rows = ledger().lock().unwrap_or_else(|e| e.into_inner());
        let row = rows.entry(self.name).or_insert_with(|| Arm {
            name: self.name,
            interval: self.interval,
            cpu_ns: 0,
            launches: 0,
            total_launches: 0,
            cost_ns: 0,
            ended: Instant::now(),
            last_pass: Instant::now(),
        });
        row.last_pass = Instant::now();
        row.launches = *self.launches.get_mut();
        row.total_launches = row.total_launches.saturating_add(row.launches);
        row.cpu_ns = row.cpu_ns.saturating_add(cpu);
        let cost = cpu.saturating_add(self.launches.get_mut().saturating_mul(300_000_000));
        if cost >= 10_000_000 {
            row.cost_ns = cost;
            row.ended = Instant::now();
        }
        row.interval = self.interval;
        // Last, so a reader sees the pass as open or as finished, never as neither.
        served::finished(self.name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launched_children_charge_the_pass_even_without_thread_cpu() {
        let pass = Pass::enter("launch_cost_contract", Duration::from_secs(1));
        for _ in 0..3 {
            note_launch();
        }
        assert_eq!(current_launches(), Some(3));
        drop(pass);
        let row = rows()
            .into_iter()
            .find(|row| row.name == "launch_cost_contract")
            .unwrap();
        assert!(row.cost_ns >= 900_000_000);
        assert_eq!(row.total_launches, 3);
        let next = Pass::enter("launch_cost_contract", Duration::from_secs(1));
        note_launch();
        drop(next);
        let next = rows()
            .into_iter()
            .find(|row| row.name == "launch_cost_contract")
            .unwrap();
        assert_eq!((next.launches, next.total_launches), (1, 4));
        assert!(gap_for(row.name, row.interval, row.cost_ns, 0.08) > row.interval);
        let wake = Pass::enter("worker_wake", Duration::from_secs(1));
        note_launch();
        assert_eq!(current_launches(), Some(1));
        drop(wake);
    }

    #[test]
    fn wake_job_budget_preserves_small_jobs_and_bounds_heavy_jobs() {
        let interval = Duration::from_secs(10);
        assert_eq!(wake_gap("trust_sweep", interval, 1_000_000), interval);
        assert_eq!(
            wake_gap("trust_sweep", interval, 2_000_000_000),
            Duration::from_secs(20)
        );
        drop(PassCost {
            name: "trust_sweep",
            interval,
            cpu: std::sync::atomic::AtomicU64::new(2_000_000_000),
            launches: std::sync::atomic::AtomicU64::new(0),
        });
        assert!(!admit("trust_sweep"));
    }

    #[test]
    fn lead_and_mail_deadlines_are_not_cpu_throttled() {
        for name in ["lead_wake", "lead_settle", "mail_arm", "arm_watch"] {
            drop(PassCost {
                name,
                interval: Duration::from_secs(60),
                cpu: std::sync::atomic::AtomicU64::new(60_000_000_000),
                launches: std::sync::atomic::AtomicU64::new(100),
            });
            assert!(admit(name), "{name} must retain its deadline");
            assert!(!gaps().iter().any(|(slowed, _, _)| *slowed == name));
        }
    }

    #[test]
    fn small_demands_keep_their_cadence_and_heavy_arms_share_the_rest() {
        let result = shares(&[0.01, 0.02, 0.4, 0.5], 0.15);
        assert_eq!(result.first(), Some(&0.01));
        assert_eq!(result.get(1), Some(&0.02));
        assert!(result
            .get(2)
            .is_some_and(|share| (*share - 0.06).abs() < 1e-10));
        assert!(result.iter().sum::<f64>() <= 0.15 + 1e-10);
    }

    #[test]
    fn a_job_someone_waits_on_never_waits_past_its_ceiling() {
        for name in ["ci_tier", "merge_queue"] {
            assert_eq!(
                gap_for(name, Duration::from_secs(180), 30_000_000_000, 0.001),
                Duration::from_secs(360)
            );
            assert_eq!(
                gap_for(name, Duration::from_secs(180), 10_000_000, 0.1),
                Duration::from_millis(100)
            );
        }
        for (name, interval, longest) in [
            ("attention_arm", 30, 60),
            ("question_stamp", 1, 60),
            ("question_judge", 3_600, 3_600),
            ("pr_idle", 900, 7_200),
            ("retirement_sweep", 300, 600),
            ("roster_sweep", 300, 600),
            ("worktree_sweep", 600, 7_200),
            ("park_sweep", 600, 1_800),
            ("machine_watch", 300, 900),
            ("fleet_touch", 240, 240),
            ("provider_cap_commands", 120, 600),
            ("node_liveness", 300, 600),
            ("slot_cutover", 120, 600),
            ("main_revert", 60, 600),
            // Nobody waits on this one, so its share alone sets the gap.
            ("symptom_recheck", 600, 500_000),
        ] {
            assert_eq!(
                gap_for(name, Duration::from_secs(interval), 500_000_000_000, 0.001),
                Duration::from_secs(longest),
                "{name}"
            );
        }
        for (name, interval, longest) in [("worker_wake", 60, 60), ("notice_route", 5, 60)] {
            assert_eq!(
                wake_gap(name, Duration::from_secs(interval), 500_000_000_000),
                Duration::from_secs(longest),
                "{name}"
            );
        }
    }

    #[test]
    fn a_job_nobody_waits_on_rests_even_when_its_pass_is_cheap() {
        let interval = Duration::from_secs(600);
        assert_eq!(
            gap_for("lead_eval", interval, 10_000_000, 0.1),
            Duration::from_secs(7_200)
        );
        // A share that asks for more than the rest still gets it.
        assert_eq!(
            gap_for("lead_eval", interval, 500_000_000_000, 0.001),
            Duration::from_secs(500_000)
        );
    }

    #[test]
    fn helper_cpu_is_committed_once_and_idle_checks_preserve_cost() {
        let name = "ledger_helper_contract";
        let served = || {
            let passes = served::passes();
            let pass = passes.iter().find(|pass| pass.job == name).unwrap();
            (pass.running_s.is_some(), pass.finished_s.is_some())
        };
        let context = Context(std::sync::Arc::new(PassCost::start(
            name,
            Duration::from_secs(60),
        )));
        let helper = context.clone();
        helper
            .0
            .cpu
            .fetch_add(32_000_000, std::sync::atomic::Ordering::Relaxed);
        drop(context);
        assert_eq!(served(), (true, false), "a first pass that runs is named");
        assert!(!rows().iter().any(|row| row.name == name));
        drop(helper);
        assert_eq!(served(), (false, true));
        let row = rows().into_iter().find(|row| row.name == name).unwrap();
        assert_eq!((row.cpu_ns, row.cost_ns), (32_000_000, 32_000_000));
        let ended = row.ended;
        drop(PassCost {
            name,
            interval: Duration::from_secs(60),
            launches: std::sync::atomic::AtomicU64::new(0),
            cpu: std::sync::atomic::AtomicU64::new(1_000_000),
        });
        let row = rows().into_iter().find(|row| row.name == name).unwrap();
        assert_eq!((row.cpu_ns, row.cost_ns), (33_000_000, 32_000_000));
        assert_eq!(row.ended, ended);
        assert!(row.last_pass > ended, "a cheap pass is still a pass");
    }
}

#[cfg(test)]
mod cpu_window_tests {
    use super::*;
    #[test]
    fn cpu_window_discards_old_baselines_even_after_long_gaps() {
        let now = Instant::now();
        let reading = |at| (at, 0, 0, BTreeMap::new(), BTreeMap::new());
        let mut samples = std::collections::VecDeque::from([
            reading(now),
            reading(now + Duration::from_secs(3600)),
        ]);
        prune_cpu_window(&mut samples, now + Duration::from_secs(3600));
        assert_eq!(samples.len(), 1);
        assert_eq!(samples.front().unwrap().0, now + Duration::from_secs(3600));
    }
}
