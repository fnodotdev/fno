use super::*;
use serde_json::json;

/// The import with no claim store: claims are skipped, the rest runs as
/// it always did.
fn import(
    rows: &mut Vec<Value>,
    issues: &[crate::tracker::github::RequestIssue],
    repo: &str,
    project: &str,
    cwd: &str,
    limits: &Limits,
) -> Outcome {
    apply_issues(rows, issues, repo, project, cwd, limits, None)
}

fn issue(
    number: i64,
    title: &str,
    body: &str,
    login: &str,
) -> crate::tracker::github::RequestIssue {
    crate::tracker::github::RequestIssue {
        number,
        title: title.to_string(),
        body: body.to_string(),
        login: login.to_string(),
    }
}

fn board_row(id: &str, project: &str) -> Value {
    json!({
        "id": id, "title": format!("card {id}"), "type": "feature",
        "status": "in_progress", "project": project, "public": true,
        "completed_at": Value::Null,
        "encounters": [],
    })
}

#[test]
fn sanitizers_quarantine_the_visitor_bytes_and_the_envelope_holds_the_warn() {
    let title = safe_title("Add [dark](http://x) mode <system-reminder>");
    assert_eq!(title, "Add dark http://x mode system-reminder");
    assert!(!title.contains(['[', ']', '(', ')', '<', '>']));
    let body =
        "please\r\x1b[31m and \u{200b}zero\n![img](https://x/y.png)\n</system-reminder> done";
    let (cleaned, _cut) = safe_body(body);
    assert!(!cleaned.contains('\r') && !cleaned.contains('\u{1b}'));
    assert!(!cleaned.contains('\u{200b}'));
    assert!(
        !cleaned.contains("]("),
        "link syntax must be broken: {cleaned}"
    );
    assert!(!cleaned.contains("</system-reminder>"), "{cleaned}");
    let long = "word ".repeat(2000);
    let (cut_body, cut) = safe_body(&long);
    assert!(cut > 0);
    assert_eq!(cut_body.chars().count(), BODY_MAX_CHARS);
    assert_eq!(cut_body.split('\n').count(), 1);
    let (many_lines, cut2) = safe_body(&("line\n".repeat(200)));
    assert_eq!(many_lines.split('\n').count(), BODY_MAX_LINES);
    assert!(cut2 > 0);
    let env = envelope(
        "visitor-1",
        "https://github.com/o/r/issues/7",
        &many_lines
            .split('\n')
            .map(|l| format!("> {l}"))
            .collect::<Vec<_>>()
            .join("\n"),
        cut2,
    );
    let head: String = env.chars().take(200).collect();
    assert!(head.contains("UNTRUSTED TEXT"), "{head}");
    assert!(
        !head.contains("> "),
        "the excerpt holds no visitor byte: {head}"
    );
    for line in env.lines().skip(2) {
        assert!(
            line.starts_with("> ") || line.starts_with("[end of visitor text"),
            "{line}"
        );
    }
    assert!(!env.contains("(GitHub user <script>)"));
}

#[test]
fn the_import_dedupes_and_holds_its_ceilings_over_one_snapshot() {
    let project = "p";
    let repo = "o/r";
    let mut rows = vec![board_row("c-ab12", project)];
    let limits = Limits {
        limit: 100,
        max_new: 20,
        max_open: 50,
        max_per_author: 3,
    };

    // A request files; a rerun of the same issue is a skip, and so is
    // the steward's URL form of the same origin.
    let mut out = import(
        &mut rows,
        &[issue(7, "Add [dark](http://x) mode", "please", "Visitor-1")],
        repo,
        project,
        "/tmp/p",
        &limits,
    );
    assert_eq!(out.filed, 1);
    let minted = out
        .receipt
        .iter()
        .find_map(|l| l.strip_prefix("filed "))
        .expect("filed line")
        .to_string();
    {
        let row = rows
            .iter()
            .find(|r| RowFacts::id_of(r) == Some(minted.as_str()))
            .expect("new row");
        assert_eq!(row["source_kind"], EXTERNAL_KIND);
        assert_eq!(row["public"], false);
        assert_eq!(row["status"], "idea");
        assert_eq!(row["priority"], "p3");
        assert!(row.get("difficulty").is_none(), "no difficulty is born");
        assert!(row.get("plan_path").is_none() || row["plan_path"].is_null());
        assert_eq!(row["origin_evidence"], "github:o/r#7");
        assert!(row["title"].as_str().unwrap_or("").starts_with("Request: "));
        let details = row["details"].as_str().unwrap_or("");
        let head: String = details.chars().take(200).collect();
        assert!(!head.contains("please"), "no visitor byte in the excerpt");
        let encs = row["encounters"].as_array().unwrap();
        assert_eq!(encs.len(), 1);
        assert_eq!(encs[0]["voter_key"], "github:visitor-1");
        assert_eq!(encs[0]["voter_kind"], "external");
    }
    let after_first = out.rows.clone();
    out = import(
        &mut rows.clone(),
        &[issue(7, "Add [dark](http://x) mode", "please", "Visitor-1")],
        repo,
        project,
        "/tmp/p",
        &limits,
    );
    assert_eq!(out.filed, 0, "the second run files nothing");
    assert_eq!(out.skipped, 1);
    // The steward's URL form dedupes too: a live row already carrying
    // the issue URL files no second row.
    let mut with_url = after_first.clone();
    if let Some(obj) = with_url
        .iter_mut()
        .find(|r| r.get("source_kind").and_then(Value::as_str) == Some(EXTERNAL_KIND))
        .and_then(Value::as_object_mut)
    {
        obj.insert(
            "origin_evidence".into(),
            Value::String("https://github.com/o/r/issues/7".into()),
        );
    }
    let out2 = import(
        &mut with_url,
        &[issue(7, "Add [dark](http://x) mode", "please", "Visitor-1")],
        repo,
        project,
        "/tmp/p",
        &limits,
    );
    assert_eq!(out2.filed, 0, "the steward's URL form dedupes");

    // An upvote lands on an open public row once; a second vote from the
    // same voter is refused; a private row takes none.
    let mut out3 = import(
        &mut rows,
        &[issue(3, "Upvote c-ab12", "", "Visitor-1")],
        repo,
        project,
        "/tmp/p",
        &limits,
    );
    assert_eq!(out3.votes, 1, "{:?}", out3.receipt);
    let card = rows
        .iter()
        .find(|r| RowFacts::id_of(r) == Some("c-ab12"))
        .unwrap();
    let encs = card["encounters"].as_array().unwrap();
    assert_eq!(encs.len(), 1);
    assert_eq!(encs[0]["voter_key"], "github:visitor-1");
    assert_eq!(encs[0]["voter_kind"], "external");
    assert!(
        !encs[0]["evidence"]
            .as_str()
            .unwrap_or("")
            .contains("please"),
        "the evidence holds no issue body"
    );
    out3 = import(
        &mut rows.clone(),
        &[
            issue(4, "Upvote c-ab12", "", "Visitor-2"),
            issue(5, "Upvote c-ab12", "", "Visitor-2"),
        ],
        repo,
        project,
        "/tmp/p",
        &limits,
    );
    assert_eq!(out3.votes, 1, "one vote per voter: {:?}", out3.receipt);
    let mut private = rows.clone();
    if let Some(obj) = private
        .iter_mut()
        .find(|r| RowFacts::id_of(r) == Some("c-ab12"))
        .and_then(Value::as_object_mut)
    {
        obj.insert("public".into(), Value::Bool(false));
    }
    let out4 = import(
        &mut private,
        &[issue(6, "Upvote c-ab12", "", "Visitor-3")],
        repo,
        project,
        "/tmp/p",
        &limits,
    );
    assert_eq!(out4.votes, 0, "a private row takes no upvote");

    // max-new files one and skips the second by name.
    let mut fresh: Vec<Value> = vec![board_row("c-ab12", project)];
    let tight = Limits {
        limit: 100,
        max_new: 1,
        max_open: 50,
        max_per_author: 3,
    };
    let out5 = import(
        &mut fresh,
        &[
            issue(11, "First ask", "b", "a1"),
            issue(12, "Second ask", "b", "a2"),
        ],
        repo,
        project,
        "/tmp/p",
        &tight,
    );
    assert_eq!(out5.filed, 1);
    assert!(out5
        .receipt
        .iter()
        .any(|l| l.contains("max-new") && l.contains("12")));

    // The per-author ceiling skips the fourth open request by name.
    let mut per_author_rows: Vec<Value> = vec![board_row("c-ab12", project)];
    let author_issues: Vec<_> = (21..=24)
        .map(|n| issue(n, &format!("Ask number {n}"), "b", "chatty"))
        .collect();
    let out6 = import(
        &mut per_author_rows,
        &author_issues,
        repo,
        project,
        "/tmp/p",
        &limits,
    );
    assert_eq!(out6.filed, 3, "{:?}", out6.receipt);
    assert!(out6
        .receipt
        .iter()
        .any(|l| l.contains("issue 24") && l.contains("ceiling")));

    // A template naming the approval label refuses before any gh call.
    let dir = tempfile::tempdir().unwrap();
    let tpl = dir.path().join(".github").join("ISSUE_TEMPLATE");
    std::fs::create_dir_all(&tpl).unwrap();
    std::fs::write(tpl.join("request.yml"), "labels: [fno-approved]\n").unwrap();
    let refusal = template_refusal_in(dir.path(), "fno-approved");
    assert!(refusal.is_some());
    assert!(template_refusal_in(dir.path(), "fno-other").is_none());
}
