use super::*;

/// Poisons the child lane for the duration of one test: `FNO_AGENT_BIN`
/// points at a path that cannot spawn, so any child hop fails to launch
/// while an in-process read answers normally. The prior value is restored
/// on every exit path; nextest runs this test in its own process, and the
/// restore also keeps a threaded `cargo test` from leaking the poison.
pub(crate) struct MissingBin(Option<std::ffi::OsString>);

impl MissingBin {
    pub(crate) fn poison() -> Self {
        let prior = std::env::var_os("FNO_AGENT_BIN");
        std::env::set_var("FNO_AGENT_BIN", "/nonexistent/fno-agent-poisoned");
        MissingBin(prior)
    }
}

impl Drop for MissingBin {
    fn drop(&mut self) {
        match self.0.take() {
            Some(v) => std::env::set_var("FNO_AGENT_BIN", v),
            None => std::env::remove_var("FNO_AGENT_BIN"),
        }
    }
}

/// Points `FNO_CLAIMS_ROOT` at a scratch store for one test: the merge lock
/// writes its claim row under the tempdir instead of the machine store. The
/// prior value is restored on every exit path, mirroring [`MissingBin`].
pub(crate) struct SandboxClaimRoot(Option<std::ffi::OsString>);

impl SandboxClaimRoot {
    pub(crate) fn at(root: &std::path::Path) -> Self {
        let prior = std::env::var_os("FNO_CLAIMS_ROOT");
        std::env::set_var("FNO_CLAIMS_ROOT", root);
        SandboxClaimRoot(prior)
    }
}

impl Drop for SandboxClaimRoot {
    fn drop(&mut self) {
        match self.0.take() {
            Some(v) => std::env::set_var("FNO_CLAIMS_ROOT", v),
            None => std::env::remove_var("FNO_CLAIMS_ROOT"),
        }
    }
}

/// The cut legs ride in-process readers, so they answer even when no child
/// binary can spawn. Each leg once launched an `authorized-merge` child per
/// read; under load each launch cost 10-20s wall, and a failed launch read
/// as `unknown` or dropped the leg's evidence, which the merge receipt then
/// reported as an unread grant or a missing probe.
#[test]
fn cut_legs_answer_in_process_without_a_child_hop() {
    let _poison = MissingBin::poison();
    let dir = tempfile::tempdir().expect("tempdir");
    let (state, reason) = resolve_durable_grant(1320, dir.path());
    assert_eq!(state, "absent");
    assert_eq!(reason, "no graph-linked node carries this PR");
    // Cut 4: the pr-worktree resolve rides the worktree read in process. The
    // tempdir carries no origin, so the gh read refuses; the refusal names
    // the read it ran, never the child seam.
    assert!(
        matches!(&resolve_pr_worktree(1320, dir.path()),
            Err(message) if (message.contains("gh") || message.contains("read"))
                && !message.contains("fno-agent")),
        "the pr-worktree resolve must answer in process without a child hop"
    );
    // Cut 5: the merge lock rides the claims store in process. The sandboxed
    // store keeps the acquire off the machine store; with the child lane
    // poisoned, the acquire wins and the drop releases, both in process.
    let _root = SandboxClaimRoot::at(dir.path());
    let outcome = acquire_merge_lock(dir.path(), 1320);
    assert!(
        matches!(outcome, LockOutcome::Acquired(_)),
        "the merge lock acquire must answer in process without a child hop"
    );
    drop(outcome);
    assert!(
        merge_lock_is_free(dir.path()),
        "the guard drop must release the merge lock in process"
    );
}

#[test]
fn flow_claim_lifecycle_and_judgment_transport() {
    {
        let dir = tempfile::tempdir().unwrap();
        let _root = SandboxClaimRoot::at(dir.path());
        let first = acquire_flow_claim(dir.path(), 7);
        assert!(matches!(&first, LockOutcome::Acquired(_)));
        match acquire_flow_claim(dir.path(), 7) {
            LockOutcome::Held(reason) => {
                assert!(reason.contains(&format!("pid{}", std::process::id())));
            }
            LockOutcome::Acquired(_) => panic!("duplicate flow admitted"),
        }
        assert!(matches!(
            acquire_flow_claim(dir.path(), 8),
            LockOutcome::Acquired(_)
        ));
        drop(first);
        assert!(matches!(
            acquire_flow_claim(dir.path(), 7),
            LockOutcome::Acquired(_)
        ));
    }
    {
        let dir = tempfile::tempdir().unwrap();
        let _root = SandboxClaimRoot::at(dir.path());
        let key = format!("merge-flow:{}:7", lock_repo_root(dir.path()).display());
        let old = crate::claims::acquire(
            &key,
            "dead-flow",
            crate::claims::AcquireOpts {
                pid: Some(99_999_999),
                root: configured_claim_root(),
                ..Default::default()
            },
        );
        assert!(matches!(old, crate::claims::AcquireOutcome::Acquired(_)));
        assert!(matches!(
            acquire_flow_claim(dir.path(), 7),
            LockOutcome::Acquired(_)
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let _claims = SandboxClaimRoot::at(dir.path());
        let _restore_bin = MissingBin::poison();
        let script = dir.path().join("agent-stub");
        let marker = dir.path().join("calls");
        let claim =
            crate::claims::claim_path(&merge_lock_key(dir.path()), Some(dir.path())).unwrap();
        std::fs::write(
            &script,
            format!(
                r#"#!/usr/bin/env python3
import json,sys,pathlib
request=json.load(sys.stdin)
op=request.get('op','decide')
claim=pathlib.Path({claim})
with open({marker},'a') as f: f.write(op+'\n')
if op=='merge-preflight':
    assert claim.exists()
    calls=pathlib.Path({marker}).read_text().splitlines()
    if len(calls)==1:
        print(json.dumps({{'outcome':'judgment_needed','warnings':[],'facts':{{}}}}))
    else:
        print(json.dumps({{'outcome':'refused','detail':'fixture refusal'}}))
elif op=='merge-judgment':
    assert request['pr']==7
    assert request['effect']=='merge'
    assert request['decide_only'] is True
    assert not claim.exists(), 'judgment still holds merge lock'
    print(json.dumps({{'outcome':'judged'}}))
else:
    assert claim.exists(), 'decision did not reacquire merge lock'
    print(json.dumps({{'outcome':'refused','detail':'fixture refusal'}}))
"#,
                claim = json!(claim.to_string_lossy()),
                marker = json!(marker.to_string_lossy())
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("FNO_AGENT_BIN", &script);
        let mut lock = acquire_merge_lock(dir.path(), 7);
        let mut ceiling = FlowCeiling::start(120);
        let ask = Ask {
            approved: Some(true),
            source: "config",
            require_checks: true,
            authority: "manifest",
            accept_flake: false,
        };
        let result = flow_decision(7, dir.path(), &ask, 30, &mut ceiling, &mut lock);
        assert_eq!(result.pointer("/outcome"), Some(&json!("refused")));
        assert_eq!(
            std::fs::read_to_string(marker).unwrap(),
            "merge-preflight\nmerge-judgment\nmerge-preflight\n"
        );
        assert!(ceiling.stages.iter().any(|(name, _)| *name == "judgment"));
        assert!(!ceiling.excluded.is_zero());
        drop(lock);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let _restore_bin = MissingBin::poison();
        let script = dir.path().join("agent-stub");
        std::fs::write(&script, "#!/bin/sh\ncat\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("FNO_AGENT_BIN", script);
        let ask = Ask {
            approved: Some(true),
            source: "config",
            require_checks: true,
            authority: "manifest",
            accept_flake: false,
        };
        let payload = authorized_merge(7, dir.path(), &ask, "authorized-head", 10);
        assert_eq!(
            payload.pointer("/covered_head"),
            Some(&json!("authorized-head"))
        );
        assert_eq!(payload.pointer("/decide_only"), Some(&json!(false)));
        assert_eq!(payload.pointer("/effect"), Some(&json!("merge")));
    }
}
