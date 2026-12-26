//! What fno counts over the whole backlog: PRs merged, sessions, active days
//! and the streak. Each count carries the first day it saw, so a reader can
//! say since when.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;

use chrono::{DateTime, NaiveDate, TimeZone};

use crate::node_row::NodeRow;

/// One count, and how much of it falls on each local day. A thing with no
/// known day is in `n` and on no day.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Count {
    pub n: u64,
    pub days: BTreeMap<NaiveDate, u64>,
}

impl Count {
    /// The first day it covers.
    pub fn since(&self) -> Option<NaiveDate> {
        self.days.keys().next().copied()
    }

    /// The count from `start` on, or all of it.
    pub fn count_from(&self, start: Option<NaiveDate>) -> u64 {
        match start {
            Some(start) => self.days.range(start..).map(|(_, n)| n).sum(),
            None => self.n,
        }
    }

    /// Count each thing once, on the day it has.
    fn over(days: impl Iterator<Item = Option<NaiveDate>>) -> Count {
        let mut out = Count::default();
        for day in days {
            out.n += 1;
            if let Some(day) = day {
                *out.days.entry(day).or_default() += 1;
            }
        }
        out
    }
}

/// Note that `key` was seen on `day`, and keep the earliest day.
fn earliest<K: Eq + Hash>(
    seen: &mut HashMap<K, Option<NaiveDate>>,
    key: K,
    day: Option<NaiveDate>,
) {
    match seen.entry(key) {
        Entry::Occupied(mut at) => {
            let first = at.get().iter().copied().chain(day).min();
            at.insert(first);
        }
        Entry::Vacant(at) => {
            at.insert(day);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Figures {
    /// Distinct merged PRs, by URL. A PR sits on the day its work closed.
    pub prs_merged: Count,
    /// Distinct sessions recorded on backlog nodes, by the day each began.
    pub sessions: Count,
    /// Distinct days a recorded session started on.
    pub active_days: Count,
    /// Active days in a row up to today, or up to yesterday while today has
    /// none yet.
    pub streak: u64,
}

impl Figures {
    /// Fold every row, closed and archived ones too. `now` sets the time
    /// zone the days are read in.
    pub(super) fn fold<Tz: TimeZone>(rows: &[NodeRow], now: &DateTime<Tz>) -> Figures {
        let zone = now.timezone();
        let day = |stamp: Option<&str>| -> Option<NaiveDate> {
            let at = DateTime::parse_from_rfc3339(stamp?).ok()?;
            Some(at.with_timezone(&zone).date_naive())
        };
        let mut sessions = HashMap::new();
        let mut days = BTreeSet::new();
        for s in rows.iter().flat_map(NodeRow::sessions) {
            let Some(id) = s.session_id.as_deref().filter(|id| !id.is_empty()) else {
                continue;
            };
            let began = day(s.started_at.as_deref());
            earliest(&mut sessions, id, began);
            days.extend(began);
        }
        Figures {
            prs_merged: merged(rows, day),
            sessions: Count::over(sessions.into_values()),
            active_days: Count::over(days.iter().copied().map(Some)),
            streak: streak(&days, now.date_naive()),
        }
    }
}

/// A merged PR's identity: its URL, else its project and number.
#[derive(PartialEq, Eq, Hash)]
enum Pr<'a> {
    Url(String),
    Numbered(&'a str, u64),
}

fn merged(rows: &[NodeRow], day: impl Fn(Option<&str>) -> Option<NaiveDate>) -> Count {
    let mut seen = HashMap::new();
    for row in rows {
        // No row carries a merge time today. The day the node closed stands
        // in for it: they are the same day for nearly every PR.
        let at = day(row.merged_at.as_deref()).or_else(|| day(row.completed_at.as_deref()));
        let primary = (&row.merge_status, &row.pr_url, row.pr_number);
        let extra = row
            .additional_prs()
            .iter()
            .map(|p| (&p.merge_status, &p.url, p.number));
        for (status, url, number) in std::iter::once(primary).chain(extra) {
            if status.as_deref() != Some("merged") {
                continue;
            }
            let url = url.as_deref().map(str::trim).filter(|u| !u.is_empty());
            let pr = match (url, number) {
                (Some(url), _) => Pr::Url(url.to_lowercase()),
                (None, Some(n)) => Pr::Numbered(row.project().unwrap_or_default(), n),
                (None, None) => continue,
            };
            earliest(&mut seen, pr, at);
        }
    }
    Count::over(seen.into_values())
}

fn streak(days: &BTreeSet<NaiveDate>, today: NaiveDate) -> u64 {
    let end = if days.contains(&today) {
        Some(today)
    } else {
        today.pred_opt()
    };
    std::iter::successors(end, NaiveDate::pred_opt)
        .take_while(|d| days.contains(d))
        .count() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn figures_count_each_pr_session_and_day_once() {
        let url = "https://github.com/Demo/shop/pull/7";
        let session = |id: &str, at: &str| json!({"session_id": id, "started_at": at});
        let rows = crate::node_row::rows_from_values(vec![
            json!({"id": "x-1", "pr_number": 7, "pr_url": url, "merge_status": "merged",
                "completed_at": "2026-12-20T10:00:00Z",
                "sessions": [session("a", "2026-12-21T09:00:00Z"),
                    session("a", "2026-12-21T11:00:00Z"),
                    session("b", "2026-12-22T09:00:00Z")]}),
            // The same PR on a second node that closed later, spelled another
            // way, and one that was closed.
            json!({"id": "x-2", "pr_number": 9, "merge_status": "closed",
                "completed_at": "2026-12-22T10:00:00Z",
                "additional_prs": [{"number": 7, "url": url.to_lowercase(),
                    "merge_status": "merged"}],
                "sessions": [session("c", "2026-12-23T09:00:00Z"),
                    session("d", "2026-12-10T09:00:00Z")]}),
            // A merged PR on a node that is still open has no day.
            json!({"id": "x-3", "pr_number": 8, "merge_status": "merged"}),
        ]);
        let at = |stamp: &str| DateTime::parse_from_rfc3339(stamp).unwrap();
        let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d);
        let got = Figures::fold(&rows, &at("2026-12-24T08:00:00Z"));
        let count = |n: u64, days: &[u32]| Count {
            n,
            days: days.iter().filter_map(|d| Some((day(*d)?, 1))).collect(),
        };
        assert_eq!(got.prs_merged, count(2, &[20]));
        assert_eq!(got.sessions, count(4, &[10, 21, 22, 23]));
        assert_eq!(got.active_days, got.sessions);
        assert_eq!(got.sessions.since(), day(10));
        assert_eq!(got.sessions.count_from(day(22)), 2);
        assert_eq!(got.prs_merged.count_from(None), 2);
        assert_eq!(got.streak, 3, "three days in a row that end yesterday");
        // A day with no session between today and the last one ends it.
        let later = Figures::fold(&rows, &at("2026-12-25T08:00:00Z"));
        assert_eq!(later.streak, 0);
    }
}
