use super::*;

const TUE_NOON: i64 = 1_795_521_600;
const TUE_3AM: i64 = 1_795_489_200;
const WED_NOON: i64 = 1_795_608_000;

#[test]
fn working_hours_mark_the_user_away_outside_them_and_on_an_empty_day() {
    let toml = "[user]\ntimezone = \"UTC\"\n\n[user.working_hours]\ntue = [\"09:00-12:30\", \"13:30-24:00\"]\nwed = []\n";
    let hours = parse_user_hours(toml, "cfg").unwrap();
    assert!(!hours.away(TUE_NOON), "inside the morning range");
    assert!(hours.away(TUE_3AM), "before the first range");
    assert!(hours.away(WED_NOON), "an empty list is away all day");
    let mon = TUE_NOON - 86_400;
    assert!(hours.away(mon), "a day with no key reads as an empty list");
    assert!(!parse_user_hours("[user]\nname = \"x\"\n", "cfg")
        .unwrap()
        .away(TUE_3AM));
}

#[test]
fn a_bad_value_refuses_naming_the_file_and_line() {
    let bad_range = "[user]\ntimezone = \"UTC\"\n\n[user.working_hours]\nmon = [\"09:00-17:00\"]\ntue = [\"9-5\"]\n";
    let err = parse_user_hours(bad_range, "cfg.toml")
        .unwrap_err()
        .to_string();
    assert!(
        err.starts_with("cfg.toml:6: user.working_hours.tue:"),
        "{err}"
    );
    let bad_zone = "[user]\nname = \"x\"\ntimezone = \"Mars/Base\"\n";
    let err = parse_user_hours(bad_zone, "cfg.toml")
        .unwrap_err()
        .to_string();
    assert!(err.starts_with("cfg.toml:3: user.timezone:"), "{err}");
    let bad_day = "[user.working_hours]\nfunday = []\n";
    let err = parse_user_hours(bad_day, "cfg.toml")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("cfg.toml:2:") && err.contains("not a weekday"),
        "{err}"
    );
    let backwards = "[user.working_hours]\nmon = [\"17:00-09:00\"]\n";
    assert!(parse_user_hours(backwards, "cfg.toml").is_err());
}

#[test]
fn the_away_override_wins_until_its_time() {
    let toml = "[user.working_hours]\ntue = [\"00:00-24:00\"]\n";
    let mut hours = parse_user_hours(toml, "cfg").unwrap();
    assert!(!hours.away(TUE_NOON));
    hours.away_until = Some(TUE_NOON + 3600);
    assert!(hours.away(TUE_NOON));
    assert!(!hours.away(TUE_NOON + 3600), "the override ends by itself");
    {
        let hours = degraded_hours(Some(TUE_NOON + 3600));
        assert!(hours.away(TUE_NOON));
        assert!(!hours.away(TUE_NOON + 3600));
        assert!(!degraded_hours(None).away(TUE_NOON));
    }
}

#[test]
fn away_until_reads_lengths_clock_times_and_stamps() {
    let at = |spec| parse_away_until(spec, "UTC", TUE_NOON);
    assert_eq!(at("90m").unwrap(), TUE_NOON + 5400);
    assert_eq!(at("13:00").unwrap(), TUE_NOON + 3600);
    assert_eq!(at("11:00").unwrap(), TUE_NOON + 23 * 3600);
    assert_eq!(at("2026-11-25 12:00").unwrap(), TUE_NOON + 86_400);
    assert!(at("yesterday").is_err());
    assert!(at("-5m").is_err(), "a time in the past is refused");
    {
        assert!(parse_away_until("9223372036854775807h", "UTC", TUE_NOON).is_err());
        assert!(parse_away_until("9223372036854775807d", "UTC", TUE_NOON).is_err());
    }
}

#[test]
fn an_expired_away_reads_as_none_and_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("user-away.json");
    std::fs::write(&path, "{\"until_epoch\": 100}\n").unwrap();
    assert_eq!(read_away_until_at(&path, 50), Some(100));
    assert_eq!(read_away_until_at(&path, 200), None);
    assert!(path.exists(), "an expired file is never deleted by a read");
    std::fs::write(&path, "{\"until_epoch\": 9000}\n").unwrap();
    assert_eq!(read_away_until_at(&path, 200), Some(9000));
}

#[test]
fn a_back_record_ends_the_override_and_is_the_newest_word() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("user-away.json");
    std::fs::write(&path, "{\"until_epoch\": 9000, \"set_epoch\": 10}\n").unwrap();
    assert_eq!(
        away_word_at(&path).and_then(|w| w.until),
        Some(9000),
        "away is a word with an end"
    );
    std::fs::write(&path, "{\"back\": true, \"set_epoch\": 20}\n").unwrap();
    assert_eq!(read_away_until_at(&path, 50), None);
    let back = away_word_at(&path).expect("back is a word");
    assert_eq!((back.set_at, back.until), (20, None));
}
