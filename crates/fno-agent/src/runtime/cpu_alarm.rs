//! Sustained overload detection over the daemon's existing CPU samples.

use super::arm_pass::{self, CpuReading, Lane};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Episode {
    since: Option<Instant>,
    last: Option<Instant>,
    mailed: bool,
}

impl Episode {
    fn observe(&mut self, now: Instant, over: bool) -> bool {
        if !over
            || self
                .last
                .is_some_and(|last| now.duration_since(last) > Duration::from_secs(90))
        {
            self.since = None;
            self.mailed = false;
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
    alarm.body = Some(message(first, last, process, children));
}

fn capped(label: &str, mut rows: Vec<(f64, String)>) -> String {
    if rows.is_empty() {
        return String::new();
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    let rest = rows.len().saturating_sub(3);
    let text = rows
        .into_iter()
        .take(3)
        .map(|(_, text)| text)
        .collect::<Vec<_>>()
        .join(", ");
    let more = if rest > 0 {
        format!(" (+{rest} more)")
    } else {
        String::new()
    };
    format!(" {label}: {text}{more}.")
}

fn message(first: &CpuReading, last: &CpuReading, process: f64, children: f64) -> String {
    let seconds = last.0.duration_since(first.0).as_secs_f64().max(1.0);
    let mut jobs: Vec<_> = last
        .3
        .iter()
        .map(|(name, cpu)| {
            (
                *name,
                cpu.saturating_sub(first.3.get(name).copied().unwrap_or(0)) as f64 / 1e9 / seconds,
            )
        })
        .collect();
    jobs.sort_by(|a, b| b.1.total_cmp(&a.1));
    let top = jobs
        .first()
        .map(|(name, cost)| format!("{name} {cost:.3} cores"))
        .unwrap_or_else(|| "unattributed (no completed job samples)".into());
    let exempt = capped(
        "Wake above 0.1",
        jobs.iter()
            .filter(|(name, cost)| arm_pass::lane(name) == Lane::Wake && *cost > 0.1)
            .map(|(name, cost)| (*cost, format!("{name} {cost:.3} cores")))
            .collect(),
    );
    let slowed = capped(
        "Stretched",
        arm_pass::gaps()
            .into_iter()
            .filter(|(_, interval, gap)| *gap > interval.saturating_mul(2))
            .map(|(name, interval, gap)| {
                (
                    gap.as_secs_f64() / interval.as_secs_f64().max(1.0),
                    format!("{name} {}s->{}s budget", interval.as_secs(), gap.as_secs()),
                )
            })
            .collect(),
    );
    let overdue = capped(
        "Overdue",
        arm_pass::rows()
            .iter()
            .filter(|row| row.ended.elapsed() > row.interval.saturating_mul(2))
            .map(|row| {
                (
                    row.ended.elapsed().as_secs_f64() / row.interval.as_secs_f64().max(1.0),
                    format!(
                        "{} {}s since completion (set {}s)",
                        row.name,
                        row.ended.elapsed().as_secs(),
                        row.interval.as_secs()
                    ),
                )
            })
            .collect(),
    );
    let launches = capped(
        "Child launches in window",
        last.4
            .iter()
            .filter_map(|(name, count)| {
                let count = count.saturating_sub(first.4.get(name).copied().unwrap_or(0));
                (count > 0).then(|| (count as f64, format!("{name} {count} launches")))
            })
            .collect(),
    );
    format!("Daemon over target for 30m: {process:.3} cores / 0.40; children {children:.3} / 0.20. Top measured job: {top}. Child CPU is aggregate, not attributed.{launches}{exempt}{slowed}{overdue} Full lists: fno agent session status.")
}

pub(crate) fn reading() -> Option<String> {
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .body
        .clone()
}

pub(crate) fn notify() {
    let pending = {
        let alarm = state().lock().unwrap_or_else(|e| e.into_inner());
        if alarm.episode.mailed {
            None
        } else {
            alarm.body.clone().zip(alarm.episode.since)
        }
    };
    let Some((body, since)) = pending else {
        return;
    };
    if crate::lead_mail::send("fno/cpu-alarm", "fno", &body).is_ok() {
        let mut alarm = state().lock().unwrap_or_else(|e| e.into_inner());
        if alarm.episode.since == Some(since) {
            alarm.episode.mailed = true;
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
        episode.mailed = true;
        assert!(episode.observe(now + Duration::from_secs(1830), true));
        assert!(episode.mailed);
        assert!(!episode.observe(now + Duration::from_secs(1860), false));
        assert!(!episode.mailed);
        assert!(!episode.observe(now + Duration::from_secs(1890), true));
        assert!(!episode.observe(now + Duration::from_secs(4000), true));
        assert_eq!(episode.since, Some(now + Duration::from_secs(4000)));
    }
    #[test]
    fn message_ranks_and_caps_lists_and_counts_launches_in_the_window() {
        let first = (
            Instant::now(),
            0,
            0,
            Default::default(),
            [("old", 100)].into(),
        );
        let last = (
            first.0 + Duration::from_secs(60),
            0,
            0,
            Default::default(),
            [("old", 101), ("heavy", 10), ("medium", 7), ("small", 3)].into(),
        );
        let text = message(&first, &last, 0.5, 0.3);
        assert!(
            text.contains("heavy 10 launches, medium 7 launches, small 3 launches (+1 more)"),
            "{text}"
        );
        assert!(!text.contains("old 101"));
        assert!(!text.contains("Wake above 0.1:"));
        assert_eq!(
            capped(
                "ratio",
                vec![
                    (2.0, "a".into()),
                    (5.0, "b".into()),
                    (4.0, "c".into()),
                    (3.0, "d".into())
                ]
            ),
            " ratio: b, c, d (+1 more)."
        );
        assert_eq!(capped("empty", vec![]), "");
    }
}
