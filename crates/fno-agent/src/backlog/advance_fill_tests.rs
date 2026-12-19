use super::*;
use std::fs;
use std::path::PathBuf;

/// Isolated claims root: the dir that CONTAINS `.fno/claims`.
fn sandbox(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fno-fill-test-{name}-{}-{}",
        std::process::id(),
        crate::claims::now_ms()
    ));
    fs::create_dir_all(dir.join(".fno")).unwrap();
    dir
}

/// Declare the claims root for the guard: claim_dirs consults the
/// global side even when the test passes an explicit root, and the
/// undeclared $HOME fallback panics under test (the finalize.rs
/// save/set/restore pattern).
///
/// cargo runs a module's tests on parallel threads and the pin rides the
/// process ENV, so unpinned siblings race the reader: one test's list()
/// resolved while a sibling had re-pinned the global arm and its
/// first-wins merge displaced a seeded slot (CI 2026-09-30: a two-slot
/// seeding read back as one domain). The pin takes the crate-wide
/// `claims::test_env_lock` that every other env-pinning test holds, and
/// Drop restores the var on success and on unwind alike, so a panicking
/// body cannot leak its root into a sibling on another thread.
struct ClaimsRootPin {
    _guard: std::sync::MutexGuard<'static, ()>,
    prior: Option<std::ffi::OsString>,
}

impl Drop for ClaimsRootPin {
    fn drop(&mut self) {
        match self.prior.take() {
            Some(value) => std::env::set_var("FNO_CLAIMS_ROOT", value),
            None => std::env::remove_var("FNO_CLAIMS_ROOT"),
        }
    }
}

fn declare_claims_root(dir: &Path) -> ClaimsRootPin {
    let guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let prior = std::env::var_os("FNO_CLAIMS_ROOT");
    std::env::set_var("FNO_CLAIMS_ROOT", dir);
    ClaimsRootPin {
        _guard: guard,
        prior,
    }
}

fn node(id: &str, plan: &str, domain: &str) -> Value {
    let mut node = json!({"id": id});
    if !plan.is_empty() {
        node["plan_path"] = json!(plan);
    }
    if !domain.is_empty() {
        node["domain"] = json!(domain);
    }
    node
}

#[test]
fn peer_lane_holds_back_its_node() {
    let dir = sandbox("peer-lane");
    let _pin = declare_claims_root(&dir);
    let root = Some(dir.as_path());
    acquire_lane_slot(2, "ab-held0001", None, None, None, root)
        .unwrap()
        .unwrap();
    let verdict = classify_lane_candidate(
        &node("ab-held0001", "", "code"),
        &BTreeSet::new(),
        &[],
        &dir,
        &Thresholds::default(),
        root,
    );
    assert_eq!(verdict.as_deref(), Some("peer-lane"));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn no_surface_answers_the_unevaluated_fail_open_token() {
    let dir = sandbox("no-surface");
    let _pin = declare_claims_root(&dir);
    let root = Some(dir.as_path());
    // An empty plan and a plan_path that resolves to nothing are both
    // "the gate did not run", never a silent pass: the token is loud.
    let missing = dir.join("missing.md").to_string_lossy().to_string();
    for plan in ["", missing.as_str()] {
        let verdict = classify_lane_candidate(
            &node("ab-open0001", plan, ""),
            &BTreeSet::new(),
            &[],
            &dir,
            &Thresholds::default(),
            root,
        );
        assert_eq!(
            verdict.as_deref(),
            Some("unevaluated:no-surface"),
            "plan {plan:?}"
        );
    }
    fs::remove_dir_all(&dir).ok();
}
