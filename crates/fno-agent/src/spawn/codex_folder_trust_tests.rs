use super::*;

fn doc(marks: &[(&str, &str)]) -> toml_edit::DocumentMut {
    let rows = marks
        .iter()
        .map(|(folder, mark)| format!("[projects.\"{folder}\"]\ntrust_level = \"{mark}\"\n"));
    format!("model = \"m\" # kept\n{}", rows.collect::<String>())
        .parse()
        .unwrap()
}

#[test]
fn a_pane_start_fills_a_missing_mark_and_keeps_every_other() {
    let folders = ["/r/wt/sub", "/r/wt", "/r"].map(String::from);
    let cwd = Path::new("/r/wt/sub");
    // The marks, whether a mark is written, and the folder that is refused.
    let cases: [(&[(&str, &str)], bool, Option<&str>); 6] = [
        (&[], true, None),
        (&[("/r/wt/sub", "trusted")], false, None),
        (&[("/r/wt/sub", "untrusted")], false, Some("/r/wt/sub")),
        (&[("/r", "untrusted")], false, Some("/r")),
        (&[("/r/wt", "trusted"), ("/r", "untrusted")], true, None),
        (&[("/other", "untrusted")], true, None),
    ];
    for (marks, writes, refused) in cases {
        let mut doc = doc(marks);
        let before = doc.to_string();
        let found = untrusted_folder(&doc, &folders);
        assert_eq!(found.as_deref(), refused, "{marks:?}");
        assert_eq!(
            fill_missing_mark(&mut doc, cwd, &folders),
            writes,
            "{marks:?}"
        );
        if writes {
            assert_eq!(mark_of(&doc, "/r/wt/sub"), Some("trusted"));
            let after = doc.to_string();
            assert!(before.lines().all(|line| after.contains(line)), "{after}");
        } else {
            assert_eq!(doc.to_string(), before);
        }
    }

    // A mark under a link is a mark on the folder, also beside a trusted one.
    let tmp = tempfile::tempdir().unwrap();
    let real = real_folder(tmp.path());
    let link = real.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let [real, link] = [real, link].map(|path| path.to_string_lossy().into_owned());
    for marks in [
        &[(link.as_str(), "untrusted")][..],
        &[(real.as_str(), "trusted"), (link.as_str(), "untrusted")],
    ] {
        let found = untrusted_folder(&doc(marks), std::slice::from_ref(&real));
        assert_eq!(found.as_deref(), Some(link.as_str()), "{marks:?}");
    }
}

#[test]
fn a_pane_refusal_names_each_hook_that_waits_and_only_those() {
    let row = |key: &str, enabled: bool, trust: &str| json!({"key": key, "enabled": enabled, "trustStatus": trust, "source": "project"});
    let reply = |rows: serde_json::Value| {
        listing(&json!({"id": LIST_ID, "result": {"data": [{"hooks": rows}]}}).to_string())
    };
    let cwd = Path::new("/r");
    let quiet = [
        row("reviewed", true, "trusted"),
        row("org", true, "managed"),
        row("off", false, "untrusted"),
    ];
    let hooks = reply(json!(quiet)).unwrap().unwrap();
    assert_eq!(verdict(&hooks, cwd), Checked::Clear);

    let new = "/r/.codex/hooks.json:stop:0:0";
    let loud = json!([
        quiet[0],
        row(new, true, "untrusted"),
        row("a\nb", true, "modified")
    ]);
    let Checked::Refused(why) = verdict(&reply(loud).unwrap().unwrap(), cwd) else {
        panic!("two hooks wait for review");
    };
    for part in [new, "\"a\\nb\"", "Open Codex", "`--as thread`"] {
        assert!(why.contains(part), "{part}: {why}");
    }
    assert!(!why.contains("reviewed") && !why.contains('\n'), "{why}");

    // A folder Codex could not read whole is no answer, and neither is none.
    for data in [
        json!([]),
        json!([{"hooks": [], "errors": [{"path": "c", "message": "m"}]}]),
    ] {
        let answer = json!({"id": LIST_ID, "result": {"data": data}}).to_string();
        assert!(listing(&answer).unwrap().is_none(), "{answer}");
    }
    // Another frame is not the answer; an answer that does not read is none.
    assert!(listing(r#"{"id":1,"result":{}}"#).is_none());
    assert!(reply(json!([{"key": "k"}])).unwrap().is_none());
    assert!(listing(r#"{"id":2,"error":{"code":-32601}}"#)
        .unwrap()
        .is_none());
}
