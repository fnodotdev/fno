use super::*;
use crate::bounded_cmd::OutputBounded;

#[derive(serde::Deserialize)]
struct DeadlineDecision {
    decision: String,
    message: String,
}

#[test]
fn stuck_read_is_unknown_and_completed_read_cancels_deadline() {
    const CHILD: &str = "FNO_LEAD_DEADLINE_TEST_CHILD";
    if let Ok(mode) = std::env::var(CHILD) {
        let deadline = LeadDeadline::with_limit(Duration::from_millis(40));
        deadline.mark("history");
        if mode == "complete" {
            drop(deadline);
            std::thread::sleep(Duration::from_millis(80));
            println!("completed");
            return;
        }
        std::thread::sleep(Duration::from_secs(10));
        panic!("deadline did not terminate the stuck read");
    }
    for mode in ["stuck", "complete"] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "stuck_read_is_unknown_and_completed_read_cancels_deadline",
                "--nocapture",
                "--quiet",
            ])
            .env(CHILD, mode)
            .output_bounded(15)
            .unwrap();
        assert!(output.status.success());
        let text = String::from_utf8_lossy(&output.stdout);
        if mode == "stuck" {
            let row = text
                .lines()
                .find_map(|line| serde_json::from_str::<DeadlineDecision>(line).ok())
                .unwrap();
            assert_eq!(row.decision, "block");
            assert!(row.message.contains("unknown: timed out reading history"));
        } else {
            assert!(text.contains("completed"));
            assert!(!text.contains("timed out"));
        }
    }
}
