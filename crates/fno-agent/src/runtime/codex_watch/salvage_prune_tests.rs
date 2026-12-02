use super::*;

fn run(repo: &Path, args: &[&str]) -> String {
    let (code, out) = git(repo, args).expect("spawn git");
    assert_eq!(code, 0, "git {args:?} failed");
    out.trim().to_string()
}

fn commit(repo: &Path, file: &str, body: &str) {
    std::fs::write(repo.join(file), body).expect("write file");
    run(repo, &["add", file]);
    run(
        repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            file,
        ],
    );
}

#[test]
fn epoch_comes_from_the_salvage_ref_shape_only() {
    assert_eq!(
        salvage_epoch("refs/heads/recovery/2a2ce146-d598-47c2-93bb-513c3ddc7eb0-1792331288"),
        Some(1792331288)
    );
    assert_eq!(salvage_epoch("refs/heads/feature/x-1"), None);
    assert_eq!(salvage_epoch("refs/heads/recovery/no-epoch-here"), None);
}

#[test]
fn a_failed_listing_is_an_error_not_an_empty_prune() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(prune(dir.path(), "main", 0).is_err());
}

#[test]
fn prunes_only_stray_content_already_on_base() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    run(repo, &["init", "-q", "-b", "main"]);
    commit(repo, "a.txt", "one");
    let base_sha = run(repo, &["rev-parse", "HEAD"]);

    // Stray change `b.txt`, then the same content lands on main.
    run(repo, &["checkout", "-q", "-b", "tmp-safe"]);
    commit(repo, "b.txt", "x");
    let safe = run(repo, &["rev-parse", "HEAD"]);
    run(repo, &["checkout", "-q", "main"]);
    commit(repo, "b.txt", "x");

    // Stray change `c.txt` never reaches main.
    run(repo, &["checkout", "-q", "-b", "tmp-unsafe", &base_sha]);
    commit(repo, "c.txt", "y");
    let unsafe_sha = run(repo, &["rev-parse", "HEAD"]);
    run(repo, &["checkout", "-q", "main"]);
    run(repo, &["branch", "-q", "-D", "tmp-safe", "tmp-unsafe"]);

    let now = 1_800_000_000;
    let old = now - 7200;
    let safe_ref = format!("refs/heads/recovery/s-{old}");
    let unsafe_ref = format!("refs/heads/recovery/u-{old}");
    let fresh_ref = format!("refs/heads/recovery/f-{now}");
    run(repo, &["update-ref", &safe_ref, &safe]);
    run(repo, &["update-ref", &unsafe_ref, &unsafe_sha]);
    run(repo, &["update-ref", &fresh_ref, &safe]);

    let pruned = prune(repo, "main", now).expect("prune");
    assert_eq!(
        pruned,
        vec![Pruned {
            refname: safe_ref.clone(),
            sha: safe.clone(),
        }]
    );
    assert_eq!(
        run(repo, &["rev-parse", "-q", "--verify", &unsafe_ref]),
        unsafe_sha
    );
    assert_eq!(
        run(repo, &["rev-parse", "-q", "--verify", &fresh_ref]),
        safe
    );
}
