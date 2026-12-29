use super::*;
use crate::provider_route::{providers, ProviderRecord};
use std::collections::BTreeMap;

/// 2026-12-28T00:00:00Z, a Monday.
const MON: i64 = 1_798_416_000;
const HOUR: i64 = 3_600;
const DAY: i64 = 24 * HOUR;

fn windows(toml_text: &str) -> Vec<PeakWindow> {
    let table: toml::Table = toml_text.parse().unwrap();
    parse_windows("test", table.get("peak").unwrap()).unwrap()
}

/// The merged records under a config pinned to `text`.
fn records_under(text: &str) -> BTreeMap<String, ProviderRecord> {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, text).unwrap();
    let _config = crate::claims::EnvVarGuard::set("FNO_CONFIG", &config.to_string_lossy());
    providers(dir.path())
}

#[test]
fn the_shipped_window_holds_from_its_start_to_its_end_on_weekdays() {
    let records = records_under("");
    let held = |at: i64| held_in(&records, "zai", at).map(|h| h.until);
    let ends = Some(MON + 10 * HOUR);
    assert_eq!(held(MON + 6 * HOUR), ends, "the start edge is held");
    assert_eq!(held(MON + 8 * HOUR), ends);
    assert_eq!(held(MON + 10 * HOUR), None, "the end edge is free");
    assert_eq!(held(MON + 6 * HOUR - 1), None);
    assert_eq!(held(MON + 5 * DAY + 8 * HOUR), None, "a Saturday is free");
    // A row a zcode harness tags is held by the same record.
    let zcode = held_in(&records, "zcode", MON + 8 * HOUR).unwrap();
    assert_eq!(zcode.off_peak, "2026-12-28T10:00Z (18:00 Asia/Singapore)");
    assert_eq!(held_in(&records, "anthropic", MON + 8 * HOUR), None);
}

#[test]
fn a_window_over_midnight_belongs_to_the_day_it_starts() {
    let friday = windows("peak = [{ tz = \"UTC\", days = [\"fri\"], hours = \"22-2\" }]");
    let friday_start = MON + 4 * DAY;
    let saturday_1am = friday_start + DAY + HOUR;
    assert_eq!(
        held_until(&friday, saturday_1am),
        Some(friday_start + DAY + 2 * HOUR)
    );
    assert_eq!(held_until(&friday, friday_start + HOUR), None);
    // Windows that touch end at the last one.
    let touching = windows(
        "peak = [{ tz = \"UTC\", days = [\"mon\"], hours = \"10-12\" }, \
         { tz = \"UTC\", days = [\"mon\"], hours = \"12-14\" }]",
    );
    assert_eq!(
        held_until(&touching, MON + 11 * HOUR),
        Some(MON + 14 * HOUR)
    );
}

#[test]
fn a_config_list_replaces_the_preset_and_a_bad_one_keeps_it() {
    let at = MON + 8 * HOUR;
    let empty = records_under("[model_routing.providers.zai]\npeak = []\n");
    assert_eq!(held_in(&empty, "zai", at), None);
    let bad = records_under(
        "[model_routing.providers.zai]\npeak = [{ tz = \"Nowhere/City\", days = [\"mon\"], \
         hours = \"1-2\" }]\n",
    );
    assert!(held_in(&bad, "zai", at).is_some());
}

#[test]
fn a_person_is_proved_by_the_mark_or_a_terminal_with_no_agent() {
    let env = |pairs: &'static [(&str, &str)]| {
        move |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        }
    };
    assert!(is_person(&env(&[]), true));
    assert!(!is_person(&env(&[]), false));
    assert!(is_person(&env(&[("FNO_SPAWN_PERSON", "1")]), false));
    assert!(!is_person(&env(&[("FNO_AGENT_SELF", "w")]), true));
    assert!(!is_person(&env(&[("CLAUDE_CODE_SESSION_ID", "s")]), true));
}
