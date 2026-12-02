use super::*;
use serde_json::json;

fn open_row(id: &str) -> Value {
    json!({"id": id, "slug": id, "title": "open", "type": "feature",
               "status": "in_progress", "priority": "p2", "domain": "code"})
}

fn closed_row(id: &str) -> Value {
    json!({"id": id, "slug": id, "title": "open", "type": "feature",
               "status": "done", "priority": "p2", "domain": "code",
               "completed_at": "2026-09-23T00:00:00+00:00"})
}

#[test]
fn a_bare_evidence_less_close_is_refused_and_names_the_repairs() {
    let pre = vec![open_row("ab-evd0001")];
    let post = vec![closed_row("ab-evd0001")];
    let error = enforce(&pre, &post).unwrap_err();
    assert!(error.contains("refused: ab-evd0001"), "{error}");
    for flag in ["--pr-number", "--note", "--link", "completion_note+="] {
        assert!(error.contains(flag), "{flag} must appear: {error}");
    }
    // The remedy must name the door every caller can run: the typer
    // surface retired `backlog update --completion-note`, so naming bare
    // `fno` there sends a Python-CLI user to a refused command.
    assert!(error.contains("fno-agent backlog update"), "{error}");
}

#[test]
fn every_evidence_kind_passes_the_same_close() {
    let kinds: Vec<Value> = vec![
        json!({"pr_number": 42}),
        json!({"pr_url": "https://example.test/pull/42"}),
        json!({"additional_prs": [{"number": 7}]}),
        json!({"completion_note": "shipped as a docs change"}),
        json!({"artifact_url": "https://example.test/artifact"}),
        json!({"retired": "aged-receipt"}),
    ];
    for kind in &kinds {
        let mut post = closed_row("ab-evd0002");
        post.as_object_mut()
            .unwrap()
            .extend(kind.as_object().unwrap().clone());
        enforce(&[open_row("ab-evd0002")], &[post]).expect("evidence must pass");
    }
}
