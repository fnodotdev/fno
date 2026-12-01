use super::gated;
use crate::launch_record::parse_command;

/// Law D1521: a revival re-seats a row that already held a seat, so the
/// gate never sees it. The rule is `gated`: a launch that carries a
/// resume id is not gated, a fresh launch is. The resume of a RUNNING
/// session is refused earlier, by claude_bg_refusal, which launch_record
/// tests already pin. `claude respawn <job>` and `claude respawn --all`,
/// the other revival form, parse as no launch at all, so they never
/// reach the gate either. The full gate stays integration-tested in CI,
/// which runs on a machine whose real CPU answers the axis.
#[test]
fn a_revival_launch_is_never_gated_a_fresh_launch_is() {
    let fresh = parse_command("claude --bg --name w1 \"go\"", "/repo");
    assert!(
        !fresh.is_empty(),
        "premise: a fresh line parses as a launch"
    );
    assert!(fresh.iter().all(gated), "a fresh launch is gated");

    let revival = parse_command(
            "claude --bg --name Linnea --resume 8bb54c80-a111-4a1b-839a-14ee77c0f52d \"Lead Linnea: revival\"",
            "/repo",
        );
    assert_eq!(revival.len(), 1, "premise: the revival line parses once");
    assert!(
        revival.iter().all(|l| !gated(l)),
        "a revival is never gated"
    );

    for line in ["claude respawn t-linnea", "claude respawn --all"] {
        assert!(
            parse_command(line, "/repo").is_empty(),
            "{line} parses as no launch, so the gate never sees it"
        );
    }
}
