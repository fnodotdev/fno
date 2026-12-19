use super::*;

const FIXTURE_MD: &str = include_str!("../../tests/fixtures/intel_report.md");
const FIXTURE_FOLD: &str = include_str!("../../tests/fixtures/intel_report.json");

fn temp_dir(tag: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "fno-intel-html-{}-{tag}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The fixture report under `fold_name`, rendered. Returns the dir and
/// the outcome.
fn render_fixture(tag: &str, fold_name: &str, fold_body: &str) -> (PathBuf, RenderOutcome) {
    let dir = temp_dir(tag);
    let md = FIXTURE_MD.replace("fold: intel_report.json", &format!("fold: {fold_name}"));
    std::fs::write(dir.join("2026-09-21-0a1b2c3d.md"), md).unwrap();
    std::fs::write(dir.join(fold_name), fold_body).unwrap();
    let out = render_report(&dir.join("2026-09-21-0a1b2c3d.md")).unwrap();
    (dir, out)
}

fn rendered_page(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("2026-09-21-0a1b2c3d.html")).unwrap()
}

#[test]
fn ac3_planted_secrets_paths_blocks_and_quotes_never_reach_the_page() {
    let (dir, out) = render_fixture("ac3", "intel_report.json", FIXTURE_FOLD);
    let page = rendered_page(&dir);
    for planted in [
        "ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8",
        "sk-ant-api03-A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8S9t0",
        "AKIAIOSFODNN7EXAMPLE",
        "hunter2",
        "/Users/alice",
        "<script>alert(1)",
        "a fenced transcript paste",
    ] {
        assert!(
            !page.contains(planted),
            "planted {planted} reached the page"
        );
    }
    for marker in [
        "[redacted]",
        "~/code",
        "[omitted: quoted block]",
        "[quote omitted]",
    ] {
        assert!(page.contains(marker), "page lacks {marker}");
    }
    let correction = "rotate the [redacted] before you push";
    assert!(
        page.contains(correction),
        "correction line lost: {correction}"
    );
    assert!(out.notes.iter().any(|n| n.starts_with("scrubbed: ")));
}

#[test]
fn ac4_refusals_exit_two_and_write_nothing() {
    let dir = temp_dir("ac4");
    let md = dir.join("report.txt");
    std::fs::write(&md, "not a report").unwrap();
    assert_eq!(run_render(&[]), 2);
    assert_eq!(run_render(&["--render".to_string()]), 2);
    assert_eq!(
        run_render(&[vec!["--render".to_string(), md.display().to_string()].join(" ")]),
        2
    );
    let missing = dir.join("gone.md");
    assert_eq!(
        run_render(&["--render".to_string(), missing.display().to_string()]),
        2
    );
    let extra = dir.join("report.md");
    std::fs::write(&extra, "x").unwrap();
    assert_eq!(
        run_render(&[
            "--render".to_string(),
            extra.display().to_string(),
            "--days".to_string(),
            "7".to_string(),
        ]),
        2
    );
    assert_eq!(
        run_render(&["--render".to_string(), md.display().to_string()]),
        2
    );
    assert!(
        !dir.join("report.html").exists(),
        "no file for a refused run"
    );
}
