//! CPU accounting and fair admission for daemon background passes.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    Wake,
    ExactBackground,
    Background,
}

pub(crate) fn lane(name: &str) -> Lane {
    match name {
        "mail_arm" | "worker_wake" | "lead_wake" | "codex_watch" | "ci_cadence"
        | "watch_expiry" | "help_router" | "notice_route" | "first_check" | "spawn_watch"
        | "prompt_wait" | "headless_exit" | "schedule_fire" | "pane_loop" | "backlog_share"
        | "lease_heartbeat" | "battery_save" | "trust_sweep" | "terminal_stop" | "scrape"
        | "tool_activity" | "liveness_sweep" | "build_marks" => Lane::Wake,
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
}

thread_local! {
    static CURRENT: RefCell<Option<Context>> = const { RefCell::new(None) };
}

pub(crate) fn current_lane() -> Option<Lane> {
    CURRENT.with(|current| {
        current
            .borrow()
            .as_ref()
            .map(|context| lane(context.0.name))
    })
}

/// Water filling preserves small demands and divides the remainder equally.
pub(crate) fn shares(demand: &[f64], budget: f64) -> Vec<f64> {
    let mut result = vec![0.0; demand.len()];
    let mut pending: Vec<usize> = (0..demand.len()).collect();
    let mut left = budget.max(0.0);
    while !pending.is_empty() {
        let equal = left / pending.len() as f64;
        let small: Vec<_> = pending
            .iter()
            .copied()
            .filter(|&i| demand[i] <= equal)
            .collect();
        if small.is_empty() {
            for i in pending {
                result[i] = equal;
            }
            break;
        }
        for i in &small {
            result[*i] = demand[*i].max(0.0);
            left = (left - result[*i]).max(0.0);
        }
        pending.retain(|i| !small.contains(i));
    }
    result
}

#[derive(Clone)]
pub(crate) struct Arm {
    pub name: &'static str,
    pub interval: Duration,
    pub cpu_ns: u64,
    pub cost_ns: u64,
    pub ended: Instant,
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
    let interval = rows()
        .iter()
        .find(|row| row.name == name)
        .map(|row| row.interval)
        .unwrap_or(Duration::from_secs(60));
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

pub(crate) fn admit(name: &'static str) -> bool {
    if lane(name) == Lane::Wake {
        return true;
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
        .filter(|row| lane(row.name) != Lane::Wake)
        .collect();
    let demands: Vec<_> = background
        .iter()
        .map(|row| row.cost_ns as f64 / 1e9 / row.interval.as_secs_f64().max(1.0))
        .collect();
    let allocation = shares(&demands, background_budget());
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
        .collect()
}

fn gap_for(name: &str, interval: Duration, cost_ns: u64, rate: f64) -> Duration {
    let gap = Duration::from_secs_f64(cost_ns as f64 / 1e9 / rate);
    if matches!(name, "ci_tier" | "merge_queue") {
        gap.min(interval.saturating_mul(2))
    } else {
        gap
    }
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
    let context = Context(std::sync::Arc::new(PassCost {
        name,
        interval,
        cpu: std::sync::atomic::AtomicU64::new(0),
    }));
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

fn background_budget() -> f64 {
    type Reading = (Instant, u64, u64);
    static SAMPLES: OnceLock<Mutex<std::collections::VecDeque<Reading>>> = OnceLock::new();
    let mut samples = SAMPLES
        .get_or_init(|| Mutex::new(std::collections::VecDeque::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if samples
        .back()
        .is_none_or(|(at, _, _)| at.elapsed() >= Duration::from_secs(30))
    {
        let Some((process, _)) = crate::reader_cost::cpu_split_ns(std::process::id()) else {
            return 0.08;
        };
        let background = rows()
            .iter()
            .filter(|row| lane(row.name) != Lane::Wake)
            .map(|row| row.cpu_ns)
            .sum();
        samples.push_back((now, process, background));
        while samples.len() > 2
            && samples
                .get(1)
                .is_some_and(|(at, _, _)| now.duration_since(*at) >= Duration::from_secs(600))
        {
            samples.pop_front();
        }
    }
    let Some((first, before, before_bg)) = samples.front() else {
        return 0.08;
    };
    let Some((last, process, background)) = samples.back() else {
        return 0.08;
    };
    let elapsed = last.duration_since(*first).as_secs_f64();
    if elapsed <= 0.0 {
        return 0.08;
    }
    let other = process
        .saturating_sub(*before)
        .saturating_sub(background.saturating_sub(*before_bg)) as f64
        / 1e9
        / elapsed;
    (0.40 - other).max(0.08)
}

fn thread_cpu_ns() -> Option<u64> {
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
        Self::inherit(Context(std::sync::Arc::new(PassCost {
            name,
            interval,
            cpu: std::sync::atomic::AtomicU64::new(0),
        })))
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

impl Drop for PassCost {
    fn drop(&mut self) {
        let cpu = *self.cpu.get_mut();
        let mut rows = ledger().lock().unwrap_or_else(|e| e.into_inner());
        let row = rows.entry(self.name).or_insert_with(|| Arm {
            name: self.name,
            interval: self.interval,
            cpu_ns: 0,
            cost_ns: 0,
            ended: Instant::now(),
        });
        row.cpu_ns = row.cpu_ns.saturating_add(cpu);
        if cpu >= 10_000_000 {
            row.cost_ns = cpu;
        }
        row.interval = self.interval;
        row.ended = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_demands_keep_their_cadence_and_heavy_arms_share_the_rest() {
        let result = shares(&[0.01, 0.02, 0.4, 0.5], 0.15);
        assert_eq!(result[0], 0.01);
        assert_eq!(result[1], 0.02);
        assert!((result[2] - 0.06).abs() < 1e-10);
        assert!(result.iter().sum::<f64>() <= 0.15 + 1e-10);
    }

    #[test]
    fn pr_flow_stretches_at_most_twice_its_interval() {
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
        assert_eq!(
            gap_for(
                "retirement_sweep",
                Duration::from_secs(180),
                30_000_000_000,
                0.001
            ),
            Duration::from_secs(30000)
        );
    }

    #[test]
    fn helper_cpu_is_committed_once_and_idle_checks_preserve_cost() {
        let name = "ledger_helper_contract";
        let context = Context(std::sync::Arc::new(PassCost {
            name,
            interval: Duration::from_secs(60),
            cpu: std::sync::atomic::AtomicU64::new(12_000_000),
        }));
        let helper = context.clone();
        helper
            .0
            .cpu
            .fetch_add(20_000_000, std::sync::atomic::Ordering::Relaxed);
        drop(context);
        assert!(!rows().iter().any(|row| row.name == name));
        drop(helper);
        let row = rows().into_iter().find(|row| row.name == name).unwrap();
        assert_eq!((row.cpu_ns, row.cost_ns), (32_000_000, 32_000_000));
        drop(PassCost {
            name,
            interval: Duration::from_secs(60),
            cpu: std::sync::atomic::AtomicU64::new(1_000_000),
        });
        let row = rows().into_iter().find(|row| row.name == name).unwrap();
        assert_eq!((row.cpu_ns, row.cost_ns), (33_000_000, 32_000_000));
        assert!(admit("worker_wake"));
        assert!(admit("lead_wake"));
        assert!(admit("mail_arm"));
    }
}
