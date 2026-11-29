//! `fno-agent evals report --dashboard`: the one-read operator fold over the
//! evals history journal. Read-side only: the gate's scoring rule (a started
//! worker that runs out its budget is a failed grade) is pinned in
//! `eval_attempt`, so the timeout split reclassifies for presentation from
//! the structured `obs` markers and moves no verdict.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::evals_trend::{cohort_score, is_scored, lane_excludes, read_rows, wilson_rate, Row};

const EXIT_USAGE: i32 = 2;
const USAGE: &str =
    "usage: fno-agent evals report --dashboard [--history <jsonl>] [--days N] [--prices <json object>]";

/// Top rows shown in a breakdown table before the "and N more" line.
const TOP_ROWS: usize = 15;

pub fn run(args: &[String]) -> i32 {
    let mut history = crate::evals::history_path()
        .into_os_string()
        .into_string()
        .unwrap_or_default();
    let mut days: Option<i64> = None;
    let mut prices: Option<Value> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--history" => match it.next() {
                Some(v) => history = v.clone(),
                None => return usage_exit("--history needs a path"),
            },
            "--days" => match it.next().and_then(|v| v.parse::<i64>().ok()) {
                Some(n) if n > 0 => days = Some(n),
                _ => return usage_exit("--days needs a positive integer"),
            },
            "--prices" => match it
                .next()
                .and_then(|v| serde_json::from_str::<Value>(v).ok())
            {
                Some(v) if v.is_object() => prices = Some(v),
                _ => {
                    return usage_exit(
                        "--prices must be a JSON object of model -> per-million rates",
                    )
                }
            },
            other => return usage_exit(&format!("unknown arg {other}")),
        }
    }
    let rows = read_rows(&history, None, None);
    let now = Utc::now();
    let (in_scope, dropped) = match days {
        Some(d) => {
            let cutoff = now - chrono::Duration::days(d);
            let (kept, rest): (Vec<Row>, Vec<Row>) = rows
                .into_iter()
                .partition(|r| r.ts().is_some_and(|t| t >= cutoff));
            (kept, rest.len())
        }
        None => (rows, 0),
    };
    print!("{}", render(&in_scope, dropped, days, now, prices.as_ref()));
    0
}

fn usage_exit(why: &str) -> i32 {
    eprintln!("evals-dashboard: {why}\n{USAGE}");
    EXIT_USAGE
}

fn pct(rate: f64) -> String {
    format!("{:.1}%", rate * 100.0)
}

fn rate_table(
    rows: impl Iterator<Item = &Row>,
    key: impl Fn(&Row) -> String,
) -> Vec<(String, usize, usize)> {
    let mut groups: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for r in rows {
        let entry = groups.entry(key(r)).or_default();
        entry.0 += 1;
        if r.pass {
            entry.1 += 1;
        }
    }
    let mut table: Vec<_> = groups
        .into_iter()
        .map(|(name, (n, p))| (name, n, p))
        .collect();
    table.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    table
}

fn print_rate_table(out: &mut String, title: &str, table: &[(String, usize, usize)]) {
    out.push_str(title);
    out.push_str(":\n");
    if table.is_empty() {
        out.push_str("  (no graded rows)\n");
        return;
    }
    for (name, n, p) in table.iter().take(TOP_ROWS) {
        let rate = if *n > 0 { *p as f64 / *n as f64 } else { 0.0 };
        out.push_str(&format!("  {name:<44} {p}/{n}  {}\n", pct(rate)));
    }
    if table.len() > TOP_ROWS {
        out.push_str(&format!("  and {} more\n", table.len() - TOP_ROWS));
    }
}

fn render(
    rows: &[Row],
    dropped: usize,
    days: Option<i64>,
    now: DateTime<Utc>,
    prices: Option<&Value>,
) -> String {
    let scored: Vec<&Row> = rows.iter().filter(|r| is_scored(r)).collect();
    let passes = scored.iter().filter(|r| r.pass).count();
    let graded = scored.len();
    let (rate, lo, hi) = wilson_rate(graded, passes);

    let day = |t: DateTime<Utc>| t.format("%Y-%m-%d").to_string();
    let ts_min = rows.iter().filter_map(|r| r.ts()).min();
    let ts_max = rows.iter().filter_map(|r| r.ts()).max();

    let mut out = String::new();
    out.push_str("evals dashboard\n");
    match days {
        Some(d) => out.push_str(&format!(
            "window: last {d} days from {} ({dropped} rows outside the window dropped)\n",
            day(now)
        )),
        None => out.push_str("window: all rows\n"),
    }
    out.push_str(&format!(
        "rows in scope: {} (ts {} .. {})\n",
        rows.len(),
        ts_min.map(day).unwrap_or_else(|| "unknown".into()),
        ts_max.map(day).unwrap_or_else(|| "unknown".into()),
    ));

    if graded == 0 {
        out.push_str("headline graded pass rate: no graded rows in scope\n");
    } else {
        out.push_str(&format!(
            "headline graded pass rate: {} ({passes}/{graded})  ci95 [{}, {}]\n",
            pct(rate),
            pct(lo),
            pct(hi),
        ));
    }
    out.push_str(&format!(
        "graded rows: {graded}; unavailable or unscored: {}\n",
        rows.len() - graded
    ));

    let trees = rate_table(scored.iter().copied(), |r| r.task_id.clone());
    print_rate_table(&mut out, "pass by tree (graded rows)", &trees);

    let lanes = rate_table(scored.iter().copied(), |r| {
        r.raw_str("requested_lane")
            .filter(|s| !s.is_empty())
            .unwrap_or("(no lane)")
            .to_string()
    });
    print_rate_table(&mut out, "pass by lane (graded rows)", &lanes);

    let mut stalls = 0usize;
    let mut grader: BTreeMap<String, usize> = BTreeMap::new();
    let mut grader_skipped = 0usize;
    let mut grader_unrecorded = 0usize;
    for r in scored.iter().filter(|r| !r.pass) {
        if r.raw_obs_bool("worker_timed_out") == Some(true) {
            stalls += 1;
        } else {
            match r.raw_obs_bool("grader_ran") {
                Some(true) => {
                    let ft = r
                        .raw_str("failure_type")
                        .filter(|s| !s.is_empty())
                        .unwrap_or("(untyped)");
                    *grader.entry(ft.to_string()).or_default() += 1;
                }
                Some(false) => grader_skipped += 1,
                None => grader_unrecorded += 1,
            }
        }
    }
    let failed = graded - passes;
    out.push_str(&format!(
        "failures among graded non-pass ({failed} rows):\n"
    ));
    out.push_str(&format!("  timeout stalls: {stalls}\n"));
    let grader_total: usize = grader.values().sum();
    out.push_str(&format!("  grader failures: {grader_total}\n"));
    for (ft, n) in &grader {
        out.push_str(&format!("    {ft}: {n}\n"));
    }
    out.push_str(&format!(
        "  grader skipped (not a timeout): {grader_skipped}\n"
    ));
    out.push_str(&format!(
        "  grader marker unrecorded: {grader_unrecorded}\n"
    ));

    let mut unscored_why: BTreeMap<String, usize> = BTreeMap::new();
    for r in rows.iter().filter(|r| !is_scored(r)) {
        let why = r
            .raw_str("excluded_reason")
            .map(str::to_string)
            .or_else(|| {
                if lane_excludes(r.lane_status()) {
                    r.lane_status().map(str::to_string)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| r.raw_str("status").unwrap_or("legacy").to_string());
        *unscored_why.entry(why).or_default() += 1;
    }
    let why_list: Vec<String> = unscored_why
        .iter()
        .map(|(why, n)| format!("{why}: {n}"))
        .collect();
    out.push_str(&format!(
        "unavailable or unscored: {} rows ({})\n",
        rows.len() - graded,
        why_list.join(", ")
    ));

    let score = cohort_score(&scored, prices);
    let usage_rows = scored
        .iter()
        .filter(|r| r.raw_value("usage").is_some_and(Value::is_object))
        .count();
    let cost = &score["cost"];
    out.push_str("cost per run: ");
    if cost["measured"].as_bool() == Some(true) {
        let total = cost["dollars_total"].as_f64().unwrap_or(0.0);
        let per = if graded > 0 {
            total / graded as f64
        } else {
            0.0
        };
        let tokens = &score["tokens"];
        out.push_str(&format!(
            "${:.4} per scored run, ${:.2} total (tokens in={} out={}; usage on {usage_rows}/{graded} graded rows)\n",
            per,
            total,
            tokens["input"].as_u64().unwrap_or(0),
            tokens["output"].as_u64().unwrap_or(0),
        ));
    } else {
        out.push_str(&format!(
            "unmeasured (usage on {usage_rows}/{graded} graded rows; a measured cell prices a scope where every graded row carries usage and a complete --prices line)\n"
        ));
    }
    out
}
