//! What fno counts over the whole backlog: PRs merged, sessions, active days
//! and the streak. Each count carries the first day it saw, so a reader can
//! say since when.

use std::collections::{BTreeSet, HashSet};

use chrono::{DateTime, NaiveDate, TimeZone};

use crate::node_row::NodeRow;

/// One count and the first local day it covers. No day when no row had one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Count {
    pub n: u64,
    pub since: Option<NaiveDate>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Figures {
    /// Distinct merged PRs, by URL.
    pub prs_merged: Count,
    /// Distinct sessions recorded on backlog nodes.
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
        let mut sessions = HashSet::new();
        let mut days = BTreeSet::new();
        for s in rows.iter().flat_map(NodeRow::sessions) {
            let Some(id) = s.session_id.as_deref().filter(|id| !id.is_empty()) else {
                continue;
            };
            sessions.insert(id);
            days.extend(day(s.started_at.as_deref()));
        }
        let first = days.first().copied();
        Figures {
            prs_merged: merged(rows, day),
            sessions: Count {
                n: sessions.len() as u64,
                since: first,
            },
            active_days: Count {
                n: days.len() as u64,
                since: first,
            },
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
    let mut seen = HashSet::new();
    let mut since: Option<NaiveDate> = None;
    for row in rows {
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
            seen.insert(pr);
            since = since.into_iter().chain(day(row.merged_at.as_deref())).min();
        }
    }
    Count {
        n: seen.len() as u64,
        since,
    }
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
                "merged_at": "2026-12-20T10:00:00Z",
                "sessions": [session("a", "2026-12-21T09:00:00Z"),
                    session("a", "2026-12-21T11:00:00Z"),
                    session("b", "2026-12-22T09:00:00Z")]}),
            // The same PR on a second node, spelled another way, and one
            // that was closed.
            json!({"id": "x-2", "pr_number": 9, "merge_status": "closed",
                "additional_prs": [{"number": 7, "url": url.to_lowercase(),
                    "merge_status": "merged"}],
                "sessions": [session("c", "2026-12-23T09:00:00Z"),
                    session("d", "2026-12-10T09:00:00Z")]}),
        ]);
        let at = |stamp: &str| DateTime::parse_from_rfc3339(stamp).unwrap();
        let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d);
        let got = Figures::fold(&rows, &at("2026-12-24T08:00:00Z"));
        let count = |n: u64, since| Count { n, since };
        assert_eq!(got.prs_merged, count(1, day(20)));
        assert_eq!(got.sessions, count(4, day(10)));
        assert_eq!(got.active_days, count(4, day(10)));
        assert_eq!(got.streak, 3, "three days in a row that end yesterday");
        // A day with no session between today and the last one ends it.
        let later = Figures::fold(&rows, &at("2026-12-25T08:00:00Z"));
        assert_eq!(later.streak, 0);
    }
}
