use super::*;

// zai's 2026-11 429 shape: an undated wall clock with its own offset.
// The fixtures are the recorded 2026-11-21 incident.
const NEW_BODY: &str =
    "API Error: Request rejected (429) · Usage limit reached for 5 hour, resets 14:55 +08";

#[test]
fn undated_offset_clock_resolves_same_day_when_ahead() {
    let now = 1_795_241_100.0; // 2026-11-21T06:05:00Z
    let (resets_at, unparsed) = parse_reset_stamp(NEW_BODY, None, now);
    assert_eq!(resets_at, Some(1_795_244_100.0)); // 06:55Z, 50m out
    assert_eq!(unparsed, None);
}

#[test]
fn same_stamp_past_its_window_rolls_to_the_next_day() {
    let now = 1_795_262_400.0; // 2026-11-21T12:00:00Z, past 06:55Z
    let (resets_at, _) = parse_reset_stamp(NEW_BODY, None, now);
    assert_eq!(resets_at, Some(1_795_330_500.0)); // next day 06:55Z
}

#[test]
fn undated_zone_clock_resolves_in_the_lane_zone() {
    let now = 1_795_241_100.0; // 2026-11-21T06:05:00Z
    let body = "Your limit will reset at 14:55";
    let (resets_at, unparsed) = parse_reset_stamp(body, Some("Asia/Shanghai"), now);
    assert_eq!(resets_at, Some(1_795_244_100.0)); // 14:55+08 = 06:55Z
    assert_eq!(unparsed, None);
}

#[test]
fn undated_clock_without_a_zone_surfaces_unparsed() {
    let now = 1_795_241_100.0;
    let body = "Your limit will reset at 14:55";
    let (resets_at, unparsed) = parse_reset_stamp(body, None, now);
    assert_eq!(resets_at, None);
    assert_eq!(unparsed.as_deref(), Some("reset at 14:55"));
}

#[test]
fn dated_naive_stamps_still_parse_in_a_zone() {
    let now = 1_795_241_100.0;
    let body = "Usage limit reached for 5 hour. Your limit will reset at 2026-09-11 14:37:39";
    let (resets_at, unparsed) = parse_reset_stamp(body, Some("Asia/Shanghai"), now);
    assert_eq!(resets_at, Some(1_789_108_659.0)); // 06:37:39Z
    assert_eq!(unparsed, None);
}

#[test]
fn no_reset_word_names_no_stamp() {
    let now = 1_795_241_100.0;
    let (resets_at, unparsed) = parse_reset_stamp("quota exceeded for 5 hour", None, now);
    assert_eq!(resets_at, None);
    assert_eq!(unparsed, None);
}

#[test]
fn normalize_harvests_the_true_reset_from_the_new_body() {
    let now = 1_795_241_100.0;
    let outcome = Outcome {
        http_status: Some(429),
        exit_code: None,
        body: NEW_BODY,
        parser_failed: false,
        model: None,
        reset_timezone: None,
        now,
    };
    let n = normalize(&outcome).unwrap();
    assert_eq!(n.resets_at, Some(1_795_244_100.0));
    assert!(!n.reset_is_derived);
}
