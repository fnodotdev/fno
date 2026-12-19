use super::*;
use crate::claims::test_env_lock;

const DESIGN: &str = "---\nstatus: design\ncreated: 2026-08-01\nnode: x-aaaa\n---\n\n# T\n\n## User Stories\n\n- **US1:** first story\n- US2: second story\n| US3 | table story |\n\n## Open Questions\n\nnone\n\n## References\n\nr\n";

fn location_fixture() -> (tempfile::TempDir, Vec<(&'static str, String)>) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("plans")).unwrap();
    std::fs::write(dir.path().join("config.toml"), "plans_dir = \"plans\"\n").unwrap();
    let pins = vec![
        (
            "FNO_CONFIG",
            dir.path().join("config.toml").display().to_string(),
        ),
        (
            "FNO_STATE_DIR",
            dir.path().join("state").display().to_string(),
        ),
        (
            "FNO_SPACES_DIR",
            dir.path().join("spaces").display().to_string(),
        ),
    ];
    (dir, pins)
}

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn new(pins: &[(&'static str, String)]) -> Self {
        let saved = pins
            .iter()
            .map(|(k, _)| (*k, std::env::var_os(k)))
            .collect();
        for (k, v) in pins {
            std::env::set_var(k, v);
        }
        EnvGuard { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(old) => std::env::set_var(k, old),
                None => std::env::remove_var(k),
            }
        }
    }
}

#[test]
fn draft_appends_inside_the_plans_dir_and_a_loose_doc_refuses() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let (dir, pins) = location_fixture();
    let _env = EnvGuard::new(&pins);
    let path = dir.path().join("plans").join("p.md");
    std::fs::write(&path, DESIGN).unwrap();
    let (code, out) = draft(
        path.to_str().unwrap(),
        "greenfield",
        false,
        true,
        dir.path(),
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("status: design"));
    // AC7-HP: the default kill_criteria lands in the record fence.
    let fm_end = out[3..].find("\n---").unwrap();
    assert!(!out[..fm_end].contains("kill_criteria"), "{out}");
    assert!(out.contains("## Gate records\n\n```yaml\nkill_criteria:\n  - name: iteration_ceiling"));
    let qs = out.find("## Open Questions").unwrap();
    let es = out.find("## Execution Strategy").unwrap();
    assert!(qs < es && es < out.find("## References").unwrap());
    assert!(
        out.contains("    tasks:\n      - '1.1'\n      - '1.2'\n      - '1.3'\n"),
        "{out}"
    );
    assert!(
        out.contains("  - id: '1.1'\n    title: first story\n"),
        "{out}"
    );
    // A second draft without rewrite refuses once the doc carries one.
    std::fs::write(&path, &out).unwrap();
    assert_eq!(
        draft(path.to_str().unwrap(), "auto", false, true, dir.path()).0,
        1
    );
    // AC7-ERR: a rewrite keeps the record fence and adds no second
    // kill_criteria.
    let (code, again) = draft(path.to_str().unwrap(), "auto", true, true, dir.path());
    assert_eq!(code, 0, "{again}");
    assert_eq!(again.matches("## Gate records").count(), 1, "{again}");
    assert_eq!(again.matches("kill_criteria:").count(), 1, "{again}");

    // The location contract at the door: a doc outside the plans dir
    // refuses with the fix named, and nothing is written. no_emit=false,
    // because the preview path returns before the write-path guard.
    let loose = dir.path().join("loose.md");
    std::fs::write(&loose, DESIGN).unwrap();
    let (code, msg) = draft(
        loose.to_str().unwrap(),
        "greenfield",
        false,
        false,
        dir.path(),
    );
    assert_eq!(code, 1);
    assert!(
        msg.contains("refusing plan write outside the plans dir"),
        "{msg}"
    );
    assert!(msg.contains("fno do plan path"), "{msg}");
    assert!(
        !std::fs::read_to_string(&loose)
            .unwrap()
            .contains("## Execution Strategy"),
        "nothing was written to the refused target"
    );
}

#[test]
fn claim_derived_in_progress_drafts_but_a_drafted_one_refuses() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let (dir, pins) = location_fixture();
    let _env = EnvGuard::new(&pins);
    let path = dir.path().join("plans").join("p.md");
    std::fs::write(
        &path,
        DESIGN.replace("status: design", "status: in_progress"),
    )
    .unwrap();
    assert_eq!(
        draft(
            path.to_str().unwrap(),
            "greenfield",
            false,
            true,
            dir.path()
        )
        .0,
        0
    );
    std::fs::write(
        &path,
        DESIGN.replace("status: design", "status: in_progress")
            + "\n## Execution Strategy\n\n```yaml\nwaves: []\n```\n",
    )
    .unwrap();
    assert_eq!(
        draft(
            path.to_str().unwrap(),
            "greenfield",
            false,
            true,
            dir.path()
        )
        .0,
        1
    );
}
