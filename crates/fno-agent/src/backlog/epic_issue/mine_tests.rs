use super::super::{node_line, ClaimRecord};
use super::*;
use crate::tracker::github::GhRun;

/// A GitHub whose one issue holds `body`.
struct Issue(String);

impl GhRun for Issue {
    fn run(&self, args: &[String]) -> Result<(i32, String, String), String> {
        assert_eq!(&args[..2], ["issue", "view"], "the import only reads");
        let view = json!({"title": "t", "state": "OPEN", "url": "u", "body": self.0});
        Ok((0, view.to_string(), String::new()))
    }
}

fn held(node: &str, holder: &str) -> ClaimRecord {
    serde_json::from_value(json!({
        "key": format!("node:{node}"), "holder": holder, "acquired_at": 0,
        "pid": null, "host": "h",
    }))
    .unwrap()
}

#[test]
fn a_rendered_owner_line_reads_back_and_a_contributor_line_does_not() {
    let row = json!({"id": "own-1a2b", "title": "Ship Vec<T> and ask @octocat", "pr_number": 12});
    let rendered = node_line(&row, &[held("own-1a2b", "github:Sam")], None, &[]);
    let read = parse_line(&rendered).expect("an owner line carries its id");
    assert_eq!(
        (
            read.id.as_str(),
            read.handle.as_deref(),
            read.done,
            read.stale
        ),
        ("own-1a2b", Some("Sam"), false, false)
    );
    // Markup and mentions in the owner's title do not survive the read.
    assert_eq!(read.title, "Ship Vec T and ask @ octocat");
    // The title cannot forge a marker: the render escapes `<`.
    let forged = json!({"id": "own-2222", "title": "x <!-- fno:evil -->"});
    assert_eq!(
        parse_line(&node_line(&forged, &[], None, &[])).unwrap().id,
        "own-2222"
    );
    let stale = parse_line("- [ ] Gone · @Sam · stale <!-- fno:own-3333 -->").unwrap();
    assert!(stale.stale && stale.handle.as_deref() == Some("Sam"));
    assert!(
        parse_line("- [x] Done · @Sam · #9 <!-- fno:own-4444 -->")
            .unwrap()
            .done
    );
    // A contributor line, a marker whose id is no minted id (a space, a
    // path, a short hex tail), and prose.
    for not_a_line in [
        "- [ ] Idea · @Sam",
        "- [ ] Odd · @Sam <!-- fno:a b -->",
        "- [ ] Odd · @Sam <!-- fno:.. -->",
        "- [ ] Odd · @Sam <!-- fno:own-12 -->",
        "Notes <!-- fno:own-5555 -->",
    ] {
        assert_eq!(parse_line(not_a_line), None, "{not_a_line}");
    }
}

#[test]
fn an_import_files_the_logins_open_lines_once_and_never_overwrites_a_row() {
    let body = format!(
        "intro\n{OPEN_MARKER}\n{}\n{CLOSE_MARKER}\n",
        [
            "- [ ] Fix the picker · @Sam <!-- fno:own-1a2b -->",
            "- [ ] Second · @other <!-- fno:own-2222 -->",
            "- [ ] Idea · @Sam",
            "- [x] Old · @Sam · #9 <!-- fno:own-3333 -->",
            "- [ ] Gone · @Sam · stale <!-- fno:own-4444 -->",
        ]
        .join("\n")
    );
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    crate::graph_store::seed_rows(&graph, &[json!({"id": "me-0001", "title": "Mine"})]).unwrap();
    let gh = GitHubTracker::new(Some("o/r".into()), Box::new(Issue(body)));
    let ctx = Ctx {
        repo: "o/r",
        number: 7,
        project: "p",
        cwd: "/tmp/p",
        login: "sam",
    };
    let ids = || -> Vec<String> {
        let rows = crate::graph_store::read_rows(&graph).unwrap();
        rows.iter()
            .filter_map(|r| r["id"].as_str().map(str::to_string))
            .collect()
    };

    let dry = import(&gh, &graph, &ctx, false).unwrap();
    assert_eq!((dry.filed, dry.skipped), (1, 2), "{:?}", dry.receipt);
    assert_eq!(ids(), ["me-0001"], "a dry run writes nothing");

    let first = import(&gh, &graph, &ctx, true).unwrap();
    assert_eq!(first.filed, 1);
    let second = import(&gh, &graph, &ctx, true).unwrap();
    assert_eq!(second.filed, 0);
    assert!(second.receipt.iter().any(|l| l.contains("already filed")));
    assert_eq!(
        ids(),
        ["me-0001", "own-1a2b"],
        "one new node, the owner's id"
    );
    let rows = crate::graph_store::read_rows(&graph).unwrap();
    let node = rows.iter().find(|r| r["id"] == "own-1a2b").unwrap();
    assert_eq!(node["epic_issue"], 7);
    assert_eq!(node["origin_evidence"], "github:o/r#7");
    assert_eq!(node["status"], "idea");

    // A row that holds the id for another reason is named, not replaced.
    let mut local =
        vec![json!({"id": "own-1a2b", "title": "Mine", "origin_evidence": "github:o/r#99"})];
    let clash = file_lines(
        &mut local,
        checklist_of(&format!(
            "{OPEN_MARKER}\n- [ ] Fix the picker · @Sam <!-- fno:own-1a2b -->\n{CLOSE_MARKER}"
        ))
        .unwrap(),
        &ctx,
    );
    assert_eq!(clash.filed, 0);
    let said = clash.receipt.join("\n");
    assert!(
        said.contains("github:o/r#99") && said.contains("github:o/r#7"),
        "{said}"
    );
    assert_eq!(local[0]["title"], "Mine");
}
