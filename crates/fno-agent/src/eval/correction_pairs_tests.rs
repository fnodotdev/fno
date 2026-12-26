use super::*;
use serde_json::json;

fn line(kind: &str, uuid: &str, ts: &str, content: Value) -> Value {
    json!({"type": kind, "uuid": uuid, "timestamp": ts, "entrypoint": "cli",
           "message": {"role": kind, "content": content}})
}

fn text(s: &str) -> Value {
    json!([{"type": "text", "text": s}])
}

fn bash(s: &str, cmd: &str) -> Value {
    json!([
        {"type": "text", "text": s},
        {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": cmd}}
    ])
}

fn write(root: &std::path::Path, session: &str, rows: &[Value]) {
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    std::fs::write(root.join(format!("projects/-repo/{session}.jsonl")), body).unwrap();
}

#[test]
fn a_typed_correction_exports_as_one_scrubbed_pair_and_a_partial_one_is_dropped() {
    let root = std::env::temp_dir().join(format!("fno-pairs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("projects/-repo")).unwrap();
    let ts = |s: u32| format!("2026-12-14T10:00:{s:02}Z");
    let pair_rows = [
        line("user", "u0", &ts(0), json!("fix the parser")),
        line(
            "assistant",
            "a1",
            &ts(5),
            bash("Patching the lexer.", "cargo fmt"),
        ),
        line(
            "user",
            "u1",
            &ts(30),
            json!("no, the bug is in the parser, mail me at a@b.example"),
        ),
        line("assistant", "a2", &ts(40), text("Moving to the parser.")),
        line("user", "u2", &ts(50), json!("thanks")),
    ];
    write(&root, "s-pair", &pair_rows);
    write(&root, "s-fork", &pair_rows);
    write(
        &root,
        "s-json-secret",
        &[
            line("user", "u0", &ts(0), json!("wire the client")),
            line("assistant", "a1", &ts(5), text("Using the key.")),
            line(
                "user",
                "u1",
                &ts(30),
                json!(r#"no, the config is {"api_key": "abcdef123456"}"#),
            ),
            line("assistant", "a2", &ts(40), text("Reading the config.")),
            line("user", "u2", &ts(50), json!("thanks")),
        ],
    );
    write(
        &root,
        "s-interrupt",
        &[
            line("user", "u0", &ts(0), json!("tidy the module")),
            line(
                "assistant",
                "a1",
                &ts(5),
                bash("Deleting the helper.", "rm helper.rs"),
            ),
            line(
                "user",
                "u1",
                &ts(10),
                json!("[Request interrupted by user]"),
            ),
            line("user", "u2", &ts(30), json!("no, keep the helper")),
            line("assistant", "a2", &ts(40), text("Restoring it.")),
            line("user", "u3", &ts(50), json!("thanks")),
        ],
    );
    write(
        &root,
        "s-no-next-act",
        &[
            line("user", "u0", &ts(0), json!("fix the parser")),
            line("assistant", "a1", &ts(5), text("Patched the lexer.")),
            line("user", "u1", &ts(30), json!("no, wrong file")),
        ],
    );
    write(
        &root,
        "s-sensitive",
        &[
            line("user", "u0", &ts(0), json!("fix the config")),
            line("assistant", "a1", &ts(5), bash("Reading it.", "cat .env")),
            line("user", "u1", &ts(30), json!("no, leave the config alone")),
            line("assistant", "a2", &ts(40), text("Leaving it.")),
            line("user", "u2", &ts(50), json!("thanks")),
        ],
    );
    write(
        &root,
        "s-call-only",
        &[
            line("user", "u0", &ts(0), json!("fix the parser")),
            line(
                "assistant",
                "a1",
                &ts(5),
                json!([
                    {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "cargo fmt"}}
                ]),
            ),
            line("user", "u1", &ts(30), json!("no, wrong tool")),
            line("assistant", "a2", &ts(40), text("Switching.")),
            line("user", "u2", &ts(50), json!("thanks")),
        ],
    );
    let sources: Vec<Box<dyn TranscriptSource>> = vec![Box::new(crate::provenance::ClaudeSource {
        projects_dir: root.join("projects"),
        roots: None,
    })];
    let mut ctx = ExportCtx {
        bus: crate::provenance::BusIndex::empty(),
        witness: crate::operator_witness::SubmitIndex::empty(),
        now: 0,
        eval_target: 0,
    };
    let out = root.join("pairs.jsonl");
    let summary = export_pairs(&sources, 0, &mut ctx, &out).unwrap();
    assert_eq!(
        summary.pairs, 4,
        "pair, call-only, interrupt and masked-secret pairs; the fork dedupes"
    );
    let weeks: Vec<_> = summary.clean_pairs_per_week.iter().collect();
    assert_eq!(weeks, [(&"2026-W51".to_string(), &4)]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&out).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "owner-only");
    }
    let text = std::fs::read_to_string(&out).unwrap();
    let pair = text
        .lines()
        .map(|l| serde_json::from_str::<Pair>(l).unwrap())
        .find(|p| p.user_words.starts_with("no, the bug"))
        .unwrap();
    assert_eq!(pair.context, "fix the parser");
    assert_eq!(pair.rejected.text, "Patching the lexer.");
    assert!(pair.user_words.starts_with("no, the bug"));
    assert!(
        !text.contains("a@b.example"),
        "the email never reaches disk"
    );
    assert!(
        !text.contains("abcdef123456"),
        "the JSON-shaped key never reaches disk"
    );
    assert_eq!(pair.accepted.text, "Moving to the parser.");
    assert_eq!(pair.split, split_of(&pair.meta.root));
}
