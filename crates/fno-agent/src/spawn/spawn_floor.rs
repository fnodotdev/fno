//! A per-command model floor: `agents.profiles.<command>.min_band` names the
//! lowest band a spawn of that command may run on. Compose calls `check` with
//! the model the spawn resolved, typed pins included, and a spawn below the
//! floor refuses before any worker launches. A profile with no key never
//! reaches this module's reads.

use serde_json::{Map, Value};

use crate::route_slot::{band_rank, row_value};

const BANDS: &str = "low|medium|high|max";

pub(crate) struct Ask<'a> {
    pub command: &'a str,
    pub floor: &'a toml::Value,
    pub route: Option<&'a str>,
    pub model: Option<&'a str>,
    pub vendor: Option<&'a str>,
    pub rows: &'a Value,
    pub tiers: &'a [(String, Vec<String>)],
    pub reach: &'a Map<String, Value>,
}

/// The `--model` a harness token after the `--` fence names, if any.
pub(crate) fn fenced_model(argv: &[String]) -> Option<String> {
    let tail = argv.get(argv.iter().position(|t| t == "--")? + 1..)?;
    tail.iter().enumerate().find_map(|(i, t)| {
        if let Some(v) = t.strip_prefix("--model=") {
            return Some(v.to_string());
        }
        (t == "--model" || t == "-m")
            .then(|| tail.get(i + 1).cloned())
            .flatten()
    })
}

/// Permit, or the one refusal line.
pub(crate) fn check(ask: &Ask) -> Option<String> {
    let key = format!("agents.profiles.{}.min_band", ask.command);
    let refuse = |why: String| format!("fno agent spawn: {why}; refusing; no worker launched");
    let floor = ask.floor.as_str().map(str::trim).unwrap_or("");
    if band_rank(floor) < 0 {
        return Some(refuse(format!(
            "{key} must be one of {BANDS}, got {}",
            ask.floor
        )));
    }
    let (subject, found) = match (ask.route, ask.model, ask.vendor) {
        (Some(route), model, _) => {
            let rows = rows_where(ask.rows, |r| row_value(r, "route") == route);
            let tail = route.split_once('/').map(|(_, m)| m).or(model);
            (route, band_of(ask.tiers, ask.reach, rows, tail))
        }
        (None, Some(model), _) => {
            let rows = rows_where(ask.rows, |r| row_value(r, "model") == model);
            let by_name = rows_where(ask.rows, |r| row_value(r, "name") == model);
            (
                model,
                band_of(ask.tiers, ask.reach, [rows, by_name].concat(), Some(model)),
            )
        }
        (None, None, Some(vendor)) => {
            let prefix = format!("{vendor}/");
            let rows = rows_where(ask.rows, |r| row_value(r, "route").starts_with(&prefix));
            (vendor, band_of(ask.tiers, ask.reach, rows, None))
        }
        (None, None, None) => {
            return Some(refuse(format!(
                "{key} is {floor} but this spawn resolves no model, and a harness \
                 default has no band; name one with --route, a lane or a profile model"
            )))
        }
    };
    match found {
        Some((band, _)) if band_rank(&band) >= band_rank(floor) => None,
        Some((band, who)) => Some(refuse(format!(
            "{} may not run on {subject} ({who}, band {band}): {key} is {floor}",
            ask.command
        ))),
        None => Some(refuse(format!(
            "{} may not run on {subject}: it matches no routing.models row or \
             built-in tier, so its band is unknown and {key} is {floor}; declare \
             a routing.models row with a band",
            ask.command
        ))),
    }
}

/// The band a bare model id runs in: the weakest declared row naming it,
/// else the weakest built-in tier. `None` when neither knows the model.
pub(crate) fn model_band(
    rows: &Value,
    tiers: &[(String, Vec<String>)],
    reach: &Map<String, Value>,
    model: &str,
) -> Option<String> {
    let by_model = rows_where(rows, |r| row_value(r, "model") == model);
    let by_name = rows_where(rows, |r| row_value(r, "name") == model);
    band_of(tiers, reach, [by_model, by_name].concat(), Some(model)).map(|(band, _)| band)
}

fn rows_where(rows: &Value, keep: impl Fn(&Value) -> bool) -> Vec<(String, String)> {
    rows.as_object()
        .map(|all| {
            all.iter()
                .filter(|(_, row)| keep(row))
                .map(|(name, row)| (name.clone(), row_value(row, "band")))
                .collect()
        })
        .unwrap_or_default()
}

/// The weakest band among the matched rows, else among the built-in tiers
/// naming the model. An unbanded row ranks below every band.
fn band_of(
    tiers: &[(String, Vec<String>)],
    reach: &Map<String, Value>,
    rows: Vec<(String, String)>,
    model: Option<&str>,
) -> Option<(String, String)> {
    let weakest = |pairs: Vec<(String, String)>| {
        pairs
            .into_iter()
            .min_by_key(|(_, band)| band_rank(band))
            .map(|(who, band)| {
                (
                    if band.is_empty() {
                        "unbanded".into()
                    } else {
                        band
                    },
                    who,
                )
            })
    };
    if !rows.is_empty() {
        return weakest(rows);
    }
    let model = model?;
    let tiered = tiers
        .iter()
        .flat_map(|(band, names)| names.iter().map(move |n| (band, n)))
        .filter(|(_, name)| {
            model == name.as_str()
                || model.starts_with(name.as_str())
                || name.contains(model)
                || reach
                    .get(name.as_str())
                    .and_then(|pair| pair.get(1))
                    .and_then(Value::as_str)
                    == Some(model)
        })
        .map(|(band, name)| (format!("tier {name}"), band.clone()))
        .collect();
    weakest(tiered)
}

#[cfg(test)]
#[path = "spawn_floor_tests.rs"]
mod tests;
