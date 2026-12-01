use super::*;

/// AC3: the body form reads the same block bytes as the frontmatter form,
/// so every predicate fires the same; a plan with neither reads none.
#[test]
fn the_record_fence_reads_the_same_block_as_frontmatter() {
    let dir = tempfile::tempdir().unwrap();
    let block = "  - name: iteration_ceiling\n    predicate: iteration > 15\n    reason: r";
    let write = |name: &str, text: String| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    };
    let fm = write(
        "fm.md",
        format!("---\nstatus: ready\nkill_criteria:\n{block}\n---\n\n# T\n"),
    );
    let body = write(
            "body.md",
            format!("---\nstatus: ready\n---\n\n# T\n\n## Gate records\n\n```yaml\nkill_criteria:\n{block}\ndone_probes:\n  - \"true\"\n```\n"),
        );
    let none = write("none.md", "---\nstatus: ready\n---\n\n# T\n".into());
    let from_fm = read_plan_block(&fm).unwrap();
    assert_eq!(read_plan_block(&body).as_deref(), Some(from_fm.as_str()));
    assert_eq!(parse_entries(&from_fm).len(), 1);
    assert_eq!(read_plan_block(&none), None);
}
