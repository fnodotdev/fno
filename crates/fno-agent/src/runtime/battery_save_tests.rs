use super::*;

const AC_ONLY: &str = "Now drawing from 'AC Power'\n";
const BATTERY_4: &str = "Now drawing from 'Battery'\n -InternalBattery-0 (id=5373031)\t4%; discharging; 0:42 remaining present: true\n";
const BATTERY_92: &str = "Now drawing from 'Battery'\n -InternalBattery-0 (id=5373031)\t92%; discharging; 4:11 remaining present: true\n";
const BATTERY_NO_PCT: &str =
    "Now drawing from 'Battery'\n -InternalBattery-0 (id=5373031)\tdischarging; present: true\n";

#[test]
fn parse_reads_source_and_charge() {
    let cases = [
        (AC_ONLY, PowerSource::Ac, None),
        (BATTERY_4, PowerSource::Battery, Some(4)),
        (BATTERY_92, PowerSource::Battery, Some(92)),
    ];
    for (text, source, percent) in cases {
        let reading = parse_pmset_batt(text).expect("recognized shape parses");
        assert_eq!(reading.source, source, "{text}");
        assert_eq!(reading.percent, percent, "{text}");
    }
    assert!(
        parse_pmset_batt(BATTERY_NO_PCT)
            .is_some_and(|r| r.source == PowerSource::Battery && r.percent.is_none()),
        "a battery row with no percent still reads its source"
    );
    assert!(
        parse_pmset_batt("").is_none(),
        "empty output is not a reading"
    );
}

#[test]
fn percent_takes_the_digits_before_the_percent_sign() {
    // The row's first digits are the battery index and id; the charge
    // lives right before `%`.
    assert_eq!(percent_of_line("\t4%; discharging"), Some(4));
    assert_eq!(percent_of_line("(id=5373031)\t92%; discharging"), Some(92));
    assert_eq!(percent_of_line("no charge here"), None);
}

#[test]
fn save_fires_only_on_battery_at_or_below_threshold() {
    let threshold = BATTERY_SAVE_THRESHOLD_PCT;
    let ac_high = PowerReading {
        source: PowerSource::Ac,
        percent: None,
    };
    let battery_6 = PowerReading {
        source: PowerSource::Battery,
        percent: Some(6),
    };
    let battery_5 = PowerReading {
        source: PowerSource::Battery,
        percent: Some(5),
    };
    let battery_0 = PowerReading {
        source: PowerSource::Battery,
        percent: Some(0),
    };
    let battery_unjudged = PowerReading {
        source: PowerSource::Battery,
        percent: None,
    };
    let ups_3 = PowerReading {
        source: PowerSource::Ups,
        percent: Some(3),
    };
    assert!(!should_save(&ac_high, threshold), "AC never fires");
    assert!(
        !should_save(&battery_6, threshold),
        "above the threshold never fires"
    );
    assert!(
        should_save(&battery_5, threshold),
        "exactly at the threshold fires"
    );
    assert!(should_save(&battery_0, threshold), "zero charge fires");
    assert!(
        !should_save(&battery_unjudged, threshold),
        "no percent, no fire"
    );
    assert!(should_save(&ups_3, threshold), "a UPS counts as battery");
}

#[test]
fn beat_saves_once_per_episode_and_rearms_on_ac() {
    let episode = Mutex::new(Episode::default());
    let low = PowerReading {
        source: PowerSource::Battery,
        percent: Some(4),
    };
    let high = PowerReading {
        source: PowerSource::Battery,
        percent: Some(92),
    };
    let ac = PowerReading {
        source: PowerSource::Ac,
        percent: None,
    };
    assert!(
        !episode_take(&episode, Some(high)),
        "above threshold, no save"
    );
    assert!(episode_take(&episode, Some(low)), "first crossing fires");
    episode_settle(&episode, true);
    assert!(
        !episode_take(&episode, Some(low)),
        "the same episode does not refire"
    );
    assert!(!episode_take(&episode, Some(ac)), "AC itself never fires");
    assert!(
        episode_take(&episode, Some(low)),
        "a new discharge episode re-arms"
    );
}

#[test]
fn a_failed_save_stays_armed_for_the_next_beat() {
    let episode = Mutex::new(Episode::default());
    let low = PowerReading {
        source: PowerSource::Battery,
        percent: Some(3),
    };
    assert!(episode_take(&episode, Some(low)), "crossing fires");
    episode_settle(&episode, false);
    assert!(
        episode_take(&episode, Some(low)),
        "a failed save retries on the next beat"
    );
    episode_settle(&episode, true);
    assert!(
        !episode_take(&episode, Some(low)),
        "a successful save latches the episode"
    );
}
