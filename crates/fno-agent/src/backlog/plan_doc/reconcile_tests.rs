use super::*;

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fno-plan-reconcile-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `---\nnode: x-1\n{status_line}\n---` + body.
fn plan_doc(status_line: &str) -> String {
    let fm = if status_line.is_empty() {
        "---\nnode: x-1\n---".to_string()
    } else {
        format!("---\nnode: x-1\n{status_line}\n---")
    };
    format!("{fm}\n# Title\n\nbody text\n")
}

fn linked_plan(status: &str, node: &str) -> String {
    format!("---\nnode: {node}\nstatus: {status}\n---\n# T\n\nbody\n")
}

fn write_doc(dir: &Path, name: &str, text: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p
}

fn map(rows: &[(&str, &str)]) -> HashMap<String, String> {
    rows.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

// ------------------------------------------------------------------
// corrupt-line repair arm
// ------------------------------------------------------------------

/// The corrupt specimen shape with a claims link.
fn corrupt_doc() -> String {
    "---\nclaims: x-regress\nstatus: \"in_\"in_review\"\n---\n# T\n\nbody\n".to_string()
}

#[test]
fn repair_arm_rebuilds_a_corrupt_status_line_from_the_node() {
    let dir = tmp_dir("repair");
    write_doc(&dir, "corrupt.md", &corrupt_doc());
    let res = sweep(&dir, true, &map(&[("x-regress", "done")]));
    assert_eq!(res.repaired, 1, "{:?}", res.warnings);
    let text = read_doc(&dir.join("corrupt.md"));
    assert!(text.contains("status: \"done\""), "{text}");
    assert!(text.contains("claims: x-regress"), "{text}");
}

// ------------------------------------------------------------------
// classification (target_status)
// ------------------------------------------------------------------

#[test]
fn tier1_synonyms_rewrite() {
    for (raw, expected) in [
        ("PENDING", "design"),
        ("designed", "design"),
        ("design-locked", "ready"),
        ("reviewing", "in_review"),
        ("shipping", "in_review"),
        ("superseded-by-implementation", "superseded"),
        ("findings", "done"),
        ("research", "done"),
        ("complete", "done"),
    ] {
        assert_eq!(
            target_status(Some(&Value::Scalar(raw.into())), None),
            Some(expected.into())
        );
    }
    // `draft` is accepted vocabulary (an alias of the design rung), so
    // the sweep holds it, the same hold a retired spelling gets.
    assert_eq!(
        target_status(Some(&Value::Scalar("draft".into())), None),
        None
    );
}

/// Neither an unlinked doc nor a link to no node row is evidence of
/// abandonment, in a map that does hold rows. A superseded node still is.
#[test]
fn tier2_holds_without_node_evidence() {
    let dir = tmp_dir("no-evidence");
    let held = [
        write_doc(&dir, "open.md", "---\nstatus: open\n---\n# T\n"),
        write_doc(&dir, "nokey.md", "---\nkind: note\n---\n# T\n"),
        write_doc(&dir, "orphan.md", &linked_plan("open", "x-gone")),
    ];
    let before = held.each_ref().map(|p| read_doc(p));
    let closed = write_doc(&dir, "closed.md", &linked_plan("open", "x-closed"));

    let res = sweep(&dir, true, &map(&[("x-closed", "superseded")]));

    assert_eq!(held.each_ref().map(|p| read_doc(p)), before);
    assert_eq!(res.stood_down, 3);
    assert_eq!(res.superseded, 1);
    assert!(read_doc(&closed).contains("status: \"superseded\""));
    assert!(res
        .warnings
        .iter()
        .any(|w| w.contains("no node link") && w.contains("open.md")));
    assert!(res
        .warnings
        .iter()
        .any(|w| w.contains("link x-gone not in graph") && w.contains("orphan.md")));
}

// ------------------------------------------------------------------
// in-place rewrite (rewrite_status / ensure_done_at)
// ------------------------------------------------------------------

// ------------------------------------------------------------------
// sweep (end to end over a tmp plans dir)
// ------------------------------------------------------------------

#[test]
fn sweep_apply_normalizes_and_summarizes() {
    let dir = tmp_dir("apply");
    write_doc(&dir, "a.md", &plan_doc("status: PENDING"));
    write_doc(&dir, "b.md", &plan_doc(""));
    write_doc(&dir, "c.md", &plan_doc("status: in_review"));
    // x-1 absent from the map: b holds, c warns.
    let res = sweep(&dir, true, &map(&[("x-other", "ready")]));
    assert_eq!(
        res.summary(),
        "1 normalized, 0 superseded, 1 skipped, 1 stood down"
    );
    assert!(read_doc(&dir.join("a.md")).contains("status: \"design\""));
    assert_eq!(read_doc(&dir.join("b.md")), plan_doc(""));
}

// ------------------------------------------------------------------
// Tier 3: canonical-but-stale -> node projection
// ------------------------------------------------------------------

// ------------------------------------------------------------------
// link normalization (plan_link_id)
// ------------------------------------------------------------------

// ------------------------------------------------------------------
// absent evidence must not manufacture a terminal status
// ------------------------------------------------------------------

fn read_doc(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap()
}
