//! Provider peak hours: the windows a provider record declares, and whether a
//! new start on that provider is held now.
//!
//! The windows are data on the record (`model_routing.providers.<name>.peak`,
//! the built-in preset in `model_reach.toml`); no code names a vendor. Every
//! question takes the clock as an argument.
//!
//! A held provider is skipped or refused only when another lane can take the
//! work. A person, and a resume a person or a lead names, warn and run. Only
//! the daemon's own wakes wait.

use std::path::Path;

use chrono::{Datelike, Duration, LocalResult, NaiveDate, TimeZone, Timelike, Utc};
use chrono_tz::Tz;

/// The caller's mark that a person asked for this start. The mux sets it on a
/// click, the ssh relay sends it for a person, and the spawn seam clears it so
/// no child inherits it.
pub const PERSON_ENV: &str = "FNO_SPAWN_PERSON";

/// One declared window. `hours` is local `H-H`, start included, end excluded;
/// a window that wraps midnight belongs to the weekday it starts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeakWindow {
    tz: Tz,
    /// Monday first.
    days: [bool; 7],
    start: u32,
    end: u32,
}

#[derive(serde::Deserialize)]
struct RawWindow {
    tz: String,
    days: Vec<String>,
    hours: String,
}

const DAY_NAMES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

fn window_of(raw: RawWindow) -> Option<PeakWindow> {
    let tz: Tz = raw.tz.trim().parse().ok()?;
    let mut days = [false; 7];
    for day in &raw.days {
        let day = day.trim().to_ascii_lowercase();
        let index = DAY_NAMES.iter().position(|d| *d == day)?;
        if let Some(slot) = days.get_mut(index) {
            *slot = true;
        }
    }
    let (start, end) = fno_proto::slot_lane::parse_utc_hours(&raw.hours)?;
    days.iter().any(|d| *d).then_some(PeakWindow {
        tz,
        days,
        start: u32::from(start),
        end: u32::from(end),
    })
}

/// The `peak` value of one record. `None` when the value is malformed, which
/// prints one warning naming the record and leaves the preset in place; an
/// empty list is a real answer (no windows).
pub fn parse_windows(name: &str, value: &toml::Value) -> Option<Vec<PeakWindow>> {
    let parsed = value
        .clone()
        .try_into::<Vec<RawWindow>>()
        .ok()
        .and_then(|raws| raws.into_iter().map(window_of).collect());
    if parsed.is_none() {
        static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!(
                "model-routing: providers.{name}.peak is not a list of {{tz, days, hours}} \
                 entries (IANA zone, mon..sun, H-H); keeping the built-in windows"
            );
        }
    }
    parsed
}

/// The instant `window`, covering `now`, ends; `None` when `now` is outside.
fn end_of(window: &PeakWindow, now: i64) -> Option<i64> {
    let local = window
        .tz
        .from_utc_datetime(&Utc.timestamp_opt(now, 0).single()?.naive_utc());
    let hour = local.hour();
    let today = local.date_naive();
    let on = |date: NaiveDate| {
        window
            .days
            .get(date.weekday().num_days_from_monday() as usize)
            .copied()
            .unwrap_or(false)
    };
    let wraps = window.start > window.end;
    let end_date = if !wraps {
        (on(today) && hour >= window.start && hour < window.end).then_some(today)
    } else if hour >= window.start && on(today) {
        today.succ_opt()
    } else if hour < window.end && today.pred_opt().is_some_and(on) {
        Some(today)
    } else {
        None
    }?;
    let naive = end_date.and_hms_opt(window.end, 0, 0)?;
    let at = match window.tz.from_local_datetime(&naive) {
        LocalResult::Single(at) => at,
        LocalResult::Ambiguous(_, later) => later,
        // A clock jump skipped the end hour: the window ends an hour on.
        LocalResult::None => window
            .tz
            .from_local_datetime(&(naive + Duration::hours(1)))
            .earliest()?,
    };
    Some(at.timestamp())
}

/// When the hold over `now` lifts, walking windows that touch or overlap to the
/// true end. `None` when no window covers `now`.
pub fn held_until(windows: &[PeakWindow], now: i64) -> Option<i64> {
    let latest = |at: i64| windows.iter().filter_map(|w| end_of(w, at)).max();
    let mut until = latest(now)?;
    // Bounded: windows that cover every hour of the week never end.
    for _ in 0..32 {
        match latest(until) {
            Some(next) if next > until => until = next,
            _ => break,
        }
    }
    Some(until)
}

/// A provider a new start would land on while its windows hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    /// The vendor as the start names it.
    pub vendor: String,
    /// The record whose windows hold it (differs for a `billed_by` row).
    pub record: String,
    /// Epoch seconds when the hold lifts.
    pub until: i64,
    /// `2026-12-29T10:00Z (18:00 Asia/Singapore)`.
    pub off_peak: String,
}

impl Held {
    /// The one warning a start that runs anyway prints.
    pub fn warning(&self) -> String {
        format!(
            "provider {} is at peak hours until {}; starting anyway",
            self.vendor, self.off_peak
        )
    }
}

fn label(until: i64, tz: Tz) -> String {
    let Some(at) = Utc.timestamp_opt(until, 0).single() else {
        return until.to_string();
    };
    format!(
        "{} ({} {})",
        at.format("%Y-%m-%dT%H:%MZ"),
        tz.from_utc_datetime(&at.naive_utc()).format("%H:%M"),
        tz.name()
    )
}

/// Is `vendor` held at `now`? Its own record's windows, then those of any
/// record whose `billed_by` lists it. Records merge the preset under config.
pub fn held(cwd: &Path, vendor: &str, now: i64) -> Option<Held> {
    held_in(&crate::provider_route::providers(cwd), vendor, now)
}

pub(crate) fn held_in(
    records: &std::collections::BTreeMap<String, crate::provider_route::ProviderRecord>,
    vendor: &str,
    now: i64,
) -> Option<Held> {
    let vendor = vendor.trim().to_ascii_lowercase();
    if vendor.is_empty() {
        return None;
    }
    records
        .iter()
        .filter(|(name, record)| {
            name.eq_ignore_ascii_case(&vendor)
                || record
                    .billed_by
                    .iter()
                    .any(|b| b.eq_ignore_ascii_case(&vendor))
        })
        .find_map(|(name, record)| {
            let until = held_until(&record.peak, now)?;
            let tz = record.peak.iter().find(|w| end_of(w, now).is_some())?.tz;
            Some(Held {
                vendor: vendor.clone(),
                record: name.clone(),
                until,
                off_peak: label(until, tz),
            })
        })
}

/// The peak hold over a recorded worker: the vendor its row bills, its route's
/// first.
pub fn entry_held(cwd: &Path, entry: &crate::state::RegistryEntry, now: i64) -> Option<Held> {
    let vendor = entry
        .route_provider_id
        .as_deref()
        .or(entry.provider.as_deref())
        .filter(|v| !v.trim().is_empty())?;
    held(cwd, vendor, now)
}

/// [`entry_held`] for the row carrying `session_id`. An unreadable registry
/// holds nothing: a wake is never lost to a read fault.
pub fn session_held(home: &crate::paths::AgentsHome, session_id: &str, now: i64) -> Option<Held> {
    let registry = crate::state::load_registry(&home.registry_json()).ok()?;
    let entry = registry
        .entries
        .iter()
        .find(|e| e.harness_session_id.as_deref() == Some(session_id))?;
    entry_held(Path::new(&entry.cwd), entry, now)
}

/// The one line a resume a person or a lead names prints at peak.
pub fn warn_resume(held: Option<Held>) {
    if let Some(held) = held {
        eprintln!("fno agent session resume: warning: {}", held.warning());
    }
}

/// The vendor tag of a coordinate that names no route vendor: an opencode
/// model's provider, or the harness a `billed_by` list may name (`zcode`).
pub fn vendor_of(harness: &str, model: &str) -> Option<String> {
    use crate::harness::{AsHarness, Harness};
    match harness.as_harness() {
        Harness::Opencode => crate::claude_adopt::opencode_model_vendor(model),
        Harness::Other(word) if word == "zcode" => Some(word),
        _ => None,
    }
}

pub fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// A person is proved, never assumed: the mark, or a terminal with no agent
/// identity. A new internal caller is therefore held by default.
pub fn is_person(get: &dyn Fn(&str) -> Option<String>, stdin_is_terminal: bool) -> bool {
    let set = |key: &str| get(key).filter(|v| !v.trim().is_empty());
    if set(PERSON_ENV).is_some() {
        return true;
    }
    stdin_is_terminal
        && set("FNO_AGENT_SELF").is_none()
        && set("FNO_BG").is_none()
        && crate::claims::resolve_harness_from(|k| set(k)).is_none()
}

/// [`is_person`] over this process: the caller's own markers, including those
/// the spawn seam already took out of the live environment.
pub fn caller_is_person() -> bool {
    use std::io::IsTerminal as _;
    is_person(&crate::claims::caller_env, std::io::stdin().is_terminal())
}

#[cfg(test)]
#[path = "peak_tests.rs"]
mod tests;
