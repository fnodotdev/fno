//! Sustained overload detection over the daemon's existing CPU samples.

use super::arm_pass::{self, CpuReading, Lane};
use std::collections::BTreeSet;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Episode {
    since: Option<Instant>,
    last: Option<Instant>,
    mailed: BTreeSet<String>,
}

impl Episode {
    fn observe(&mut self, now: Instant, over: bool) -> bool {
        if !over
            || self
                .last
                .is_some_and(|last| now.duration_since(last) > Duration::from_secs(90))
        {
            self.since = None;
            self.mailed.clear();
        }
        self.last = Some(now);
        if !over {
            return false;
        }
        now.duration_since(*self.since.get_or_insert(now)) >= Duration::from_secs(1800)
    }
}

#[derive(Default)]
struct Alarm {
    episode: Episode,
    body: Option<String>,
}

fn state() -> &'static Mutex<Alarm> {
    static STATE: OnceLock<Mutex<Alarm>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(Alarm::default()))
}

pub(crate) fn observe(first: &CpuReading, last: &CpuReading) {
    let seconds = last.0.duration_since(first.0).as_secs_f64();
    if seconds < 30.0 {
        return;
    }
    let rate = |a: u64, b: u64| b.saturating_sub(a) as f64 / 1e9 / seconds;
    let process = rate(first.1, last.1);
    let children = rate(first.2, last.2);
    let mut alarm = state().lock().unwrap_or_else(|e| e.into_inner());
    if alarm.episode.last == Some(last.0) {
        return;
    }
    if !alarm
        .episode
        .observe(last.0, process > 0.40 || children > 0.20)
    {
        alarm.body = None;
        return;
    }
    let mut jobs: Vec<_> = last
        .3
        .iter()
        .map(|(name, cpu)| (*name, rate(first.3.get(name).copied().unwrap_or(0), *cpu)))
        .collect();
    jobs.sort_by(|a, b| b.1.total_cmp(&a.1));
    let top = jobs
        .first()
        .map(|(name, cost)| format!("{name} {cost:.3} cores"))
        .unwrap_or_else(|| "unattributed (no completed job samples)".into());
    let exempt = jobs
        .iter()
        .filter(|(name, cost)| arm_pass::lane(name) == Lane::Wake && *cost > 0.1)
        .map(|(name, cost)| format!("{name} {cost:.3} cores"))
        .collect::<Vec<_>>()
        .join(", ");
    let slowed = arm_pass::gaps()
        .into_iter()
        .filter(|(_, interval, gap)| *gap > interval.saturating_mul(2))
        .map(|(name, interval, gap)| {
            format!("{name} {}s->{}s budget", interval.as_secs(), gap.as_secs())
        })
        .collect::<Vec<_>>()
        .join(", ");
    let overdue = arm_pass::rows()
        .iter()
        .filter(|row| row.ended.elapsed() > row.interval.saturating_mul(2))
        .map(|row| {
            format!(
                "{} {}s since completion (set {}s)",
                row.name,
                row.ended.elapsed().as_secs(),
                row.interval.as_secs()
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    alarm.body = Some(format!("Daemon over target for 30m: {process:.3} cores / 0.40; children {children:.3} / 0.20. Top measured job: {top}. Child CPU is aggregate, not attributed. Wake above 0.1: {exempt}. Stretched: {slowed}. Overdue: {overdue}."));
}

pub(crate) fn reading() -> Option<String> {
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .body
        .clone()
}

pub(crate) fn notify(org: &serde_json::Value) {
    if reading().is_none() {
        return;
    }
    #[derive(serde::Deserialize)]
    struct Org {
        roles: Vec<Role>,
    }
    #[derive(serde::Deserialize)]
    struct Role {
        scope: Option<String>,
    }
    let Ok(org) = serde_json::from_value::<Org>(org.clone()) else {
        return;
    };
    for role in org.roles {
        let Some(scope) = role.scope else {
            continue;
        };
        let pending = {
            let alarm = state().lock().unwrap_or_else(|e| e.into_inner());
            if alarm.episode.mailed.contains(&scope) {
                None
            } else {
                alarm.body.clone().zip(alarm.episode.since)
            }
        };
        let Some((body, since)) = pending else {
            continue;
        };
        if crate::lead_mail::send("fno/cpu-alarm", &scope, &body).is_ok() {
            let mut alarm = state().lock().unwrap_or_else(|e| e.into_inner());
            if alarm.episode.since == Some(since) {
                alarm.episode.mailed.insert(scope);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sustained_episode_recovers_and_gaps_restart_the_window() {
        let now = Instant::now();
        let mut episode = Episode::default();
        for second in (0..1800).step_by(30) {
            assert!(!episode.observe(now + Duration::from_secs(second), true));
        }
        assert!(episode.observe(now + Duration::from_secs(1800), true));
        episode.mailed.insert("project".into());
        assert!(episode.observe(now + Duration::from_secs(1830), true));
        assert!(episode.mailed.contains("project"));
        assert!(!episode.observe(now + Duration::from_secs(1860), false));
        assert!(episode.mailed.is_empty());
        assert!(!episode.observe(now + Duration::from_secs(1890), true));
        assert!(!episode.observe(now + Duration::from_secs(4000), true));
        assert_eq!(episode.since, Some(now + Duration::from_secs(4000)));
    }
}
