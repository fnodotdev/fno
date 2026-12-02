use super::*;
use crate::store_remote::test_primary;

/// One host's open nodes as `open_nodes` reads them: id -> plan_path.
fn replica(nodes: &[(&str, &str)]) -> BTreeMap<String, String> {
    nodes
        .iter()
        .map(|(id, plan)| (id.to_string(), plan.to_string()))
        .collect()
}

/// The transport when nothing is configured: every ask fails, and the
/// rescue treats that as "this peer does not serve the file".
fn no_ssh(alias: &str, path: &str) -> Result<String, PlanCarryError> {
    Err(format!("ssh off: {alias} {path}").into())
}

fn bare_peers() -> BTreeMap<String, String> {
    BTreeMap::new()
}

/// No node carries a cwd: every node takes the pass-level plans root.
fn bare_cwds() -> BTreeMap<String, String> {
    BTreeMap::new()
}

#[test]
fn a_pushed_plan_lands_where_the_peer_lacks_it_even_with_a_lost_binding() {
    let primary = test_primary::start();
    let home = tempfile::tempdir().unwrap();
    let plan = home.path().join("plans/p.md");
    let plan_s = plan.to_str().unwrap();
    // A 64 KB body rides one statement.
    let body = format!("---\nstatus: ready\n---\n{}", "x".repeat(64 * 1024));
    write_atomic(&plan, &body).unwrap();
    let a = replica(&[("x-1", plan_s)]);
    let out = sync_with(
        &a,
        &bare_cwds(),
        &primary.remote,
        "a",
        home.path(),
        None,
        &bare_peers(),
        &no_ssh,
    )
    .unwrap();
    assert_eq!(out.pushed, vec!["x-1"]);
    // B has no file, and its replica lost the binding.
    std::fs::remove_file(&plan).unwrap();
    let b = replica(&[("x-1", "")]);
    let out = sync_with(
        &b,
        &bare_cwds(),
        &primary.remote,
        "b",
        home.path(),
        None,
        &bare_peers(),
        &no_ssh,
    )
    .unwrap();
    assert_eq!(out.pulled, vec!["x-1"]);
    assert_eq!(sha(&std::fs::read_to_string(&plan).unwrap()), sha(&body));
    // A second pass is quiet: nothing moved.
    let out = sync_with(
        &a,
        &bare_cwds(),
        &primary.remote,
        "a",
        home.path(),
        None,
        &bare_peers(),
        &no_ssh,
    )
    .unwrap();
    assert_eq!(out, Outcome::default());
}

#[test]
fn both_hosts_edited_since_the_last_sync_is_a_conflict_and_nothing_is_overwritten() {
    let primary = test_primary::start();
    let home = tempfile::tempdir().unwrap();
    let plan = home.path().join("plans/p.md");
    let plan_s = plan.to_str().unwrap();
    write_atomic(&plan, "v0").unwrap();
    let b = replica(&[("x-1", plan_s)]);
    sync_with(
        &b,
        &bare_cwds(),
        &primary.remote,
        "b",
        home.path(),
        None,
        &bare_peers(),
        &no_ssh,
    )
    .unwrap();
    // The peer pushes v1; B edits its own copy to v2 before it syncs.
    push(&primary.remote, "x-1", plan_s, "v1", "a").unwrap();
    write_atomic(&plan, "v2").unwrap();
    let out = sync_with(
        &b,
        &bare_cwds(),
        &primary.remote,
        "b",
        home.path(),
        None,
        &bare_peers(),
        &no_ssh,
    )
    .unwrap();
    assert_eq!(out.conflicts, vec!["x-1"]);
    assert_eq!(std::fs::read_to_string(&plan).unwrap(), "v2");
    // Untouched since its sync, B takes the peer's edit.
    write_atomic(&plan, "v1").unwrap();
    sync_with(
        &b,
        &bare_cwds(),
        &primary.remote,
        "b",
        home.path(),
        None,
        &bare_peers(),
        &no_ssh,
    )
    .unwrap();
    push(&primary.remote, "x-1", plan_s, "v3", "a").unwrap();
    let out = sync_with(
        &b,
        &bare_cwds(),
        &primary.remote,
        "b",
        home.path(),
        None,
        &bare_peers(),
        &no_ssh,
    )
    .unwrap();
    assert_eq!(out.pulled, vec!["x-1"]);
    assert_eq!(std::fs::read_to_string(&plan).unwrap(), "v3");
    // A rebind to a new path moves the carried body, never a standing conflict.
    let moved = home.path().join("plans/q.md");
    write_atomic(&moved, "v4").unwrap();
    let c = replica(&[("x-1", moved.to_str().unwrap())]);
    let out = sync_with(
        &c,
        &bare_cwds(),
        &primary.remote,
        "b",
        home.path(),
        None,
        &bare_peers(),
        &no_ssh,
    )
    .unwrap();
    assert_eq!(out.pushed, vec!["x-1"]);
    assert_eq!(
        sync_with(
            &c,
            &bare_cwds(),
            &primary.remote,
            "b",
            home.path(),
            None,
            &bare_peers(),
            &no_ssh
        )
        .unwrap(),
        Outcome::default()
    );
}

#[test]
fn a_relative_row_places_the_plan_under_each_reader_s_own_plans_root() {
    let primary = test_primary::start();
    let home_a = tempfile::tempdir().unwrap();
    let home_b = tempfile::tempdir().unwrap();
    let root_a = home_a.path().join("vault/fno/plans");
    let root_b = home_b.path().join("vault/fno/plans");
    std::fs::create_dir_all(&root_a).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();
    let plan = root_a.join("20261021-portable-plans-row.md");
    write_atomic(&plan, "v1").unwrap();
    // The writer's node row carries its absolute path; the carrier stores
    // the plans-root-relative form.
    let a = replica(&[("x-1", plan.to_str().unwrap())]);
    let out = sync_with(
        &a,
        &bare_cwds(),
        &primary.remote,
        "a",
        home_a.path(),
        Some(&root_a),
        &bare_peers(),
        &no_ssh,
    )
    .unwrap();
    assert_eq!(out.pushed, vec!["x-1"]);
    let stored = primary_rows(&primary.remote, "a")
        .unwrap()
        .get("x-1")
        .unwrap()
        .0
        .plan_path
        .clone();
    assert_eq!(stored, "20261021-portable-plans-row.md");
    assert!(!stored.contains(home_a.path().to_str().unwrap()));
    // A reader whose home differs places the body under its own root,
    // even though its node row still names the writer's absolute path.
    // The binding names a path that does not exist on this machine, the
    // way a real peer's home spelling reads here.
    let writer_path = "/Users/alice/vault/fno/plans/20261021-portable-plans-row.md";
    let b = replica(&[("x-1", writer_path)]);
    let out = sync_with(
        &b,
        &bare_cwds(),
        &primary.remote,
        "b",
        home_b.path(),
        Some(&root_b),
        &bare_peers(),
        &no_ssh,
    )
    .unwrap();
    assert_eq!(out.pulled, vec!["x-1"]);
    let placed = root_b.join("20261021-portable-plans-row.md");
    assert_eq!(sha(&std::fs::read_to_string(&placed).unwrap()), sha("v1"));
    // The second pass is quiet even though B's node row still names the
    // writer's path: the placed file already holds the row's hash.
    let out = sync_with(
        &b,
        &bare_cwds(),
        &primary.remote,
        "b",
        home_b.path(),
        Some(&root_b),
        &bare_peers(),
        &no_ssh,
    )
    .unwrap();
    assert_eq!(out, Outcome::default());
    // Target init's miss fetch resolves and returns B's own path.
    let got = fetch_with(
        "x-1",
        "",
        &primary.remote,
        "b",
        home_b.path(),
        Some(&root_b),
        &bare_peers(),
        &no_ssh,
    )
    .unwrap();
    assert_eq!(got, placed.to_str().unwrap());
}
