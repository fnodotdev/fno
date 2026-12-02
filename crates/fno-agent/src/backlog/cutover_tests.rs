use tempfile::TempDir;

use super::{collisions_prs_files, collisions_prs_rows};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

struct FakeGhProbe {
    answers: BTreeMap<String, String>,
}

impl crate::pr_status_facts::GhProbe for FakeGhProbe {
    fn run_gh(&self, _cwd: &Path, args: &[String]) -> Result<(bool, String, String), String> {
        let endpoint = args.get(1).cloned().unwrap_or_default();
        match self.answers.get(&endpoint) {
            Some(body) => Ok((true, body.clone(), String::new())),
            None => Ok((
                false,
                String::new(),
                format!("no fake answer for {endpoint}"),
            )),
        }
    }
}

#[test]
fn a_plan_file_shared_by_an_open_pr_names_that_pr() {
    // AC1: the `prs` surface takes a plan, reads every open PR through
    // the shared paginated reads, and names the PR that shares a file.
    let dir = TempDir::new().unwrap();
    let plan = dir.path().join("plan.md");
    std::fs::write(
        &plan,
        "# P\n\n## Files to Modify\n\n| File | Action |\n|---|---|\n| `crates/x.rs` | Modify |\n",
    )
    .unwrap();
    let plan_str = plan.to_str().unwrap();
    let probe = FakeGhProbe {
        answers: BTreeMap::from([
            (
                "repos/o/r/pulls?state=open&per_page=100&page=1".to_string(),
                "[{\"number\":101,\"state\":\"open\"},{\"number\":202,\"state\":\"open\"}]"
                    .to_string(),
            ),
            (
                "repos/o/r/pulls/101/files?per_page=100&page=1".to_string(),
                "[{\"filename\":\"crates/x.rs\"},{\"filename\":\"other.rs\"}]".to_string(),
            ),
            (
                "repos/o/r/pulls/202/files?per_page=100&page=1".to_string(),
                "[{\"filename\":\"unrelated.rs\"}]".to_string(),
            ),
        ]),
    };
    let my_files =
        collisions_prs_files(None, Some(plan_str), &probe, Path::new("."), "o/r").unwrap();
    assert_eq!(my_files, vec!["crates/x.rs"]);
    let (rows, notes) = collisions_prs_rows(&my_files, &probe, Path::new("."), "o/r", None);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["pr"], 101);
    assert_eq!(rows[0]["shared"], json!(["crates/x.rs"]));
    assert!(notes.is_empty());
}
