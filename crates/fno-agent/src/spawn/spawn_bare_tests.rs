use super::*;

fn params(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

#[test]
fn a_resume_marker_in_the_fence_exempts_the_seedless_claude_thread() {
    // A spawn resume continues a transcript and needs no fresh seed: the
    // marker rides harness_args (glued pre-prompt or fenced tail), and the
    // seedless check reads it there.
    let mut resumed = params(&[
        ("provider", json!("claude")),
        ("substrate", json!("thread")),
        ("name", json!("w")),
        (
            "harness_args",
            json!(["--resume=11111111-2222-3333-4444-555555555555"]),
        ),
    ]);
    admit(&mut resumed).expect("a resume needs no seed");
    let mut fresh = params(&[
        ("provider", json!("claude")),
        ("substrate", json!("thread")),
        ("name", json!("w")),
    ]);
    let (line, code) = admit(&mut fresh).expect_err("a seedless fresh thread still refuses");
    assert_eq!(code, 2);
    assert!(
        line.contains("refusing a claude thread spawn with no message"),
        "{line}"
    );
}

#[test]
fn a_bare_footnote_spawn_takes_the_thread_default_and_refuses_with_the_headless_remedy() {
    let mut bare = params(&[("provider", json!("footnote"))]);
    settle_substrate(&mut bare);
    assert_eq!(
        bare.get("substrate").and_then(Value::as_str),
        Some("thread"),
        "no --as never lands on headless or a pane"
    );
    let (line, code) = admit(&mut bare).expect_err("footnote has no thread lane");
    assert_eq!(code, 2);
    assert!(
        line.contains("the footnote thread lane is not seatable; add --as headless"),
        "{line}"
    );
    assert!(!line.contains("--as pane"), "{line}");
}

#[test]
fn muse_thread_requires_explicit_selection() {
    let mut explicit = params(&[
        ("provider", json!("muse")),
        ("substrate", json!("thread")),
        ("message", json!("Find")),
    ]);
    settle_substrate(&mut explicit);
    assert!(admit(&mut explicit).is_ok());
    let mut implicit = params(&[("provider", json!("muse")), ("message", json!("Find"))]);
    settle_substrate(&mut implicit);
    assert!(admit(&mut implicit).is_err());
}

#[test]
fn flags_parse_and_the_substrate_settles() {
    let contract = HarnessContract::packaged().unwrap();
    let chips: Vec<String> = [
        "--model",
        "gpt-5.6-luna",
        "--effort",
        "high",
        "--permission-mode",
        "read-only:never",
        "--image=/tmp/shot.png",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    assert_eq!(
        thread_refusal(&contract, "codex", &chips),
        None,
        "the implemented codex chip carriers must be admitted"
    );

    let mut p = Map::new();
    let mut rest = vec!["5m".to_string()].into_iter();
    take_flag("--wait", &mut rest, &mut p).unwrap();
    take_flag("--mux-session=s", &mut std::iter::empty(), &mut p).unwrap();
    take_flag("--print", &mut std::iter::empty(), &mut p).unwrap();
    assert_eq!(p["wait"], "5m");
    assert_eq!(p["session"], "s");
    assert_eq!(p["print"], true);
    assert!(owns("--prompt-file=-") && !owns("--bogus"));
    let err = take_flag("--prompt-file", &mut std::iter::empty(), &mut p).unwrap_err();
    assert_eq!(err, "--prompt-file needs a value");
    let mut p = Map::new();
    settle_substrate(&mut p);
    assert_eq!(p["substrate"], "thread");
    let mut p = params(&[("once", json!(true)), ("substrate", json!("pane"))]);
    settle_substrate(&mut p);
    assert_eq!(p["substrate"], "headless");
    let mut p = params(&[("substrate", json!("pane"))]);
    settle_substrate(&mut p);
    assert_eq!(p["substrate"], "pane");
}

#[test]
fn admission_refuses_in_the_python_words_and_wait_retries() {
    let mut p = params(&[
        ("provider", json!("claude")),
        ("substrate", json!("headless")),
        ("wait", json!("5m")),
        ("no_wait", json!(true)),
    ]);
    assert_eq!(
        admit(&mut p),
        Err((
            "error: --wait and --no-wait are mutually exclusive".into(),
            2
        ))
    );
    let mut p = params(&[
        ("provider", json!("claude")),
        ("substrate", json!("headless")),
        ("wait", json!("1.5m")),
    ]);
    admit(&mut p).unwrap();
    assert_eq!(p["no_wait"], true);
    assert_eq!(p["wait_secs"], 90.0);
    let mut p = params(&[
        ("provider", json!("claude")),
        ("substrate", json!("headless")),
        ("wait", json!("9".repeat(400))),
    ]);
    assert!(admit(&mut p)
        .unwrap_err()
        .0
        .starts_with("error: --wait wants"));
    let mut p = params(&[
        ("provider", json!("claude")),
        ("substrate", json!("headless")),
        ("session", json!("s")),
    ]);
    assert_eq!(
        admit(&mut p).unwrap_err().0,
        "--mux-session needs --as pane; only a pane has a mux session to spawn into"
    );
    let refusal = |reason: &str| Refusal {
        exit_code: 3,
        receipt: Some(json!({ "reason": reason })),
        event: Map::new(),
    };
    let mut calls = 0;
    let out: Result<(), Refusal> = gate_with_wait(Some(0.0), || {
        calls += 1;
        Err(refusal("max_live"))
    });
    assert_eq!(out.unwrap_err().exit_code, 3);
    assert_eq!(calls, 1, "a spent deadline stops at once");
    let mut calls = 0;
    let out: Result<(), Refusal> = gate_with_wait(Some(30.0), || {
        calls += 1;
        Err(refusal("policy"))
    });
    assert!(out.is_err());
    assert_eq!(calls, 1, "a non-waitable reason never retries");
}

fn toks(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn boundary_refuses_spawn_owned_flag_after_the_prompt() {
    // `spawn w msg --name other`: --name is spawn-owned, so the boundary
    // refuses and the corrected line moves it before the prompt.
    let crate::spawn_bare::Boundary::Refuse(err) =
        boundary_rewrite(&toks(&["w", "msg", "--name", "other"]))
    else {
        panic!("the owned flag post-prompt refuses");
    };
    assert!(
        err.contains("--name other 'w msg'"),
        "the corrected line moves the flag before the prompt: {err}"
    );
    // The corrected line never repeats the moved tokens after the fence:
    // rest[i1..] wholesale would print them twice and the pasted line
    // would carry the flag into the harness argv.
    assert!(
        !err.contains("-- --name other"),
        "the moved tokens appear once, before the prompt: {err}"
    );
    // A value flag in = form post-prompt refuses the same way.
    let crate::spawn_bare::Boundary::Refuse(err) =
        boundary_rewrite(&toks(&["w", "msg", "--wait=5m"]))
    else {
        panic!("the glued owned form refuses too");
    };
    assert!(err.contains("--wait=5m"), "{err}");
    // An owned scalar post-prompt refuses too.
    let crate::spawn_bare::Boundary::Refuse(err) =
        boundary_rewrite(&toks(&["w", "msg", "--print"]))
    else {
        panic!("the owned scalar refuses too");
    };
    assert!(err.contains("--print"), "{err}");
}

#[test]
fn boundary_refuses_a_target_init_flag_with_its_home() {
    // The stalled lead line: --deliverables behind the fence reached
    // claude's argv and the worker never booted.
    let stalled = toks(&[
        "--model",
        "sonnet",
        "/fno:target x-1",
        "--",
        "--deliverables",
        "t",
    ]);
    let crate::spawn_bare::Boundary::Refuse(err) = boundary_rewrite(&stalled) else {
        panic!("a fenced target init flag refuses");
    };
    assert!(
        err.contains("--deliverables") && err.contains("drop the flag"),
        "{err}"
    );
    // Before the prompt in = form, and after it unfenced, refuse the same.
    for line in [
        toks(&["--no-merge=1", "w", "/fno:target x-1"]),
        toks(&["w", "/fno:target x-1", "--no-merge"]),
    ] {
        let crate::spawn_bare::Boundary::Refuse(err) = boundary_rewrite(&line) else {
            panic!("a target init flag refuses: {line:?}");
        };
        assert!(err.contains("'/fno:target <node> --no-merge'"), "{err}");
    }
    // Inside the quoted prompt, inside --argv, and positional to the
    // harness behind a second fence, the flag is legal.
    for line in [
        toks(&["w", "/fno:target x-1 --no-merge"]),
        toks(&["w", "--argv", "--", "opencode", "run", "--", "--no-merge"]),
        toks(&["w", "msg", "--", "--", "--no-merge"]),
    ] {
        assert!(
            !matches!(
                boundary_rewrite(&line),
                crate::spawn_bare::Boundary::Refuse(_)
            ),
            "{line:?}"
        );
    }
}

#[test]
fn boundary_refusal_keeps_the_explicit_fence_payload() {
    // `spawn w msg --cwd /tmp -- --model big`: the owned pair moves
    // before the prompt and the fenced harness argv survives, so the
    // pasted corrected line launches with the argv the caller typed.
    let crate::spawn_bare::Boundary::Refuse(err) = boundary_rewrite(&toks(&[
        "w", "msg", "--cwd", "/tmp", "--", "--model", "big",
    ])) else {
        panic!("the owned pair post-prompt refuses");
    };
    assert!(
        err.contains("--cwd /tmp --name w msg -- --model big"),
        "{err}"
    );
    // One fence, never two: the payload rides behind the single `--`.
    assert!(!err.contains("-- -- --"), "{err}");
    // A kept passthrough pair in the argv region rides the same fence.
    let crate::spawn_bare::Boundary::Refuse(err) =
        boundary_rewrite(&toks(&["w", "msg", "--resume", "abc", "--name", "x"]))
    else {
        panic!("the owned flag refuses");
    };
    assert!(err.contains("--name x 'w msg' -- --resume abc"), "{err}");
}

#[test]
fn boundary_refusal_line_parses_on_the_next_run() {
    // `spawn t-x prompt --route r --no-wait`: the corrected line names the
    // agent under --name, carries one prompt, and prints no empty fence.
    let crate::spawn_bare::Boundary::Refuse(err) =
        boundary_rewrite(&toks(&["t-x", "prompt", "--route", "r", "--no-wait"]))
    else {
        panic!("the owned flags post-prompt refuse");
    };
    let line = err
        .split("fno agent spawn ")
        .nth(1)
        .expect("corrected line");
    assert!(!line.split(' ').any(|t| t == "--"), "{err}");
    assert_eq!(line, "--route r --no-wait --name t-x prompt");
    // Feeding the printed line back is accepted: no second refusal.
    let fed = line.split(' ').map(str::to_string).collect::<Vec<String>>();
    assert!(
        !matches!(
            boundary_rewrite(&fed),
            crate::spawn_bare::Boundary::Refuse(_)
        ),
        "{line}"
    );
}

#[test]
fn boundary_fences_unowned_post_prompt_tokens() {
    // `spawn w msg --resume abc`: --resume is harness passthrough, so the
    // pair rides argv verbatim behind an inserted explicit fence.
    let rewritten = match boundary_rewrite(&toks(&["w", "msg", "--resume", "abc"])) {
        crate::spawn_bare::Boundary::Fence(rewritten) => rewritten,
        other => panic!("the pair needs the explicit fence, got {other:?}"),
    };
    assert_eq!(rewritten, toks(&["w", "msg", "--", "--resume", "abc"]));
    // Glued unowned form rides the same fence.
    let rewritten = match boundary_rewrite(&toks(&["w", "msg", "--resume=abc"])) {
        crate::spawn_bare::Boundary::Fence(rewritten) => rewritten,
        other => panic!("the glued form needs the fence, got {other:?}"),
    };
    assert_eq!(rewritten, toks(&["w", "msg", "--", "--resume=abc"]));
    // A harness flag post-prompt rides verbatim, never parsed.
    let rewritten = match boundary_rewrite(&toks(&["w", "msg", "--model=x"])) {
        crate::spawn_bare::Boundary::Fence(rewritten) => Some(rewritten),
        crate::spawn_bare::Boundary::Keep => None,
        other => panic!("unexpected refuse: {other:?}"),
    };
    assert_eq!(rewritten, Some(toks(&["w", "msg", "--", "--model=x"])));
}

#[test]
fn boundary_keeps_the_explicit_fence_and_plain_lines() {
    // The explicit fence needs no rewrite; the payload is never scanned.
    assert!(matches!(
        boundary_rewrite(&toks(&["w", "msg", "--", "--name x"])),
        crate::spawn_bare::Boundary::Keep
    ));
    // The --argv payload fence needs no rewrite either.
    assert_eq!(
        boundary_rewrite(&toks(&["w", "msg", "--argv", "claude", "-p", "x"])),
        crate::spawn_bare::Boundary::Keep
    );
    // A prompt-less line (flags only) never rewrites.
    assert!(matches!(
        boundary_rewrite(&toks(&["--name", "w"])),
        crate::spawn_bare::Boundary::Keep
    ));
    // No post-prompt tokens: no rewrite.
    assert!(matches!(
        boundary_rewrite(&toks(&["w", "msg"])),
        crate::spawn_bare::Boundary::Keep
    ));
    // The name is positional: `spawn w` alone stays untouched.
    assert!(matches!(
        boundary_rewrite(&toks(&["w"])),
        crate::spawn_bare::Boundary::Keep
    ));
    // A name plus flags but no prompt has no post-prompt region: the
    // loop's space-form refusal decides it, never the fence insert.
    assert!(matches!(
        boundary_rewrite(&toks(&["w", "--resume", "abc"])),
        crate::spawn_bare::Boundary::Keep
    ));
}

#[test]
fn plus_flag_folds_to_the_dash_spelling_before_the_fence() {
    // The composer converts a picked +word to --word the same way, so
    // both surfaces speak one grammar.
    assert_eq!(
        plus_fold(&toks(&["+model=opus", "fix", "the", "bug"])),
        toks(&["--model=opus", "fix", "the", "bug"])
    );
    // The scalar rides through its own arm's spelling.
    assert_eq!(plus_fold(&toks(&["+yolo"])), toks(&["--yolo"]));
    // A known pair in space form consumes its value downstream; the
    // fold only relays the spelling.
    assert_eq!(
        plus_fold(&toks(&["+model", "opus", "fix"])),
        toks(&["--model", "opus", "fix"])
    );
    // A value glued to a short body folds the same.
    assert_eq!(plus_fold(&toks(&["+m2"])), toks(&["--m2"]));
}

#[test]
fn plus_fold_never_touches_non_flag_bodies_or_the_payload() {
    // A digit body is prompt text, not a flag.
    assert_eq!(plus_fold(&toks(&["thanks", "+1"])), toks(&["thanks", "+1"]));
    // A lone +, a non-letter body and a mid-token + stay prompt text.
    assert_eq!(
        plus_fold(&toks(&["+", "+-model", "a+b"])),
        toks(&["+", "+-model", "a+b"])
    );
    // A quoted phrase (one token with a space) never folds.
    assert_eq!(plus_fold(&toks(&["+model opus"])), toks(&["+model opus"]));
    // The payload after the explicit fence stays byte-exact.
    assert_eq!(
        plus_fold(&toks(&["+yolo", "--", "+model=opus"])),
        toks(&["--yolo", "--", "+model=opus"])
    );
    // The --argv payload fence stops the fold the same way.
    assert_eq!(
        plus_fold(&toks(&["--argv", "claude", "+model=opus"])),
        toks(&["--argv", "claude", "+model=opus"])
    );
}

#[test]
fn plus_fold_leaves_a_space_form_value_flag_s_value_untouched() {
    // The value of `--name +model` is the worker's name, never a flag
    // spelling; folding it would rename the worker "--model".
    assert_eq!(
        plus_fold(&toks(&["--name", "+model", "fix"])),
        toks(&["--name", "+model", "fix"])
    );
    // The equals form carries its value inside the token.
    assert_eq!(
        plus_fold(&toks(&["--name=+model", "fix"])),
        toks(&["--name=+model", "fix"])
    );
    // A folded pair reads like its -- spelling: the parse's own arm
    // consumes the next token, so a bare + after a folded flag folds
    // too, exactly as `--model --yolo` would parse.
    assert_eq!(
        plus_fold(&toks(&["+model", "+yolo", "fix"])),
        toks(&["--model", "--yolo", "fix"])
    );
}

#[test]
fn a_plus_flag_after_the_prompt_rides_behind_the_inserted_fence() {
    // Today the token joins the message; the fold makes the boundary
    // treat it as harness argv like its -- spelling.
    let rewritten = match boundary_rewrite(&plus_fold(&toks(&["w", "msg", "+model=opus"]))) {
        crate::spawn_bare::Boundary::Fence(out) => out,
        other => panic!("the folded token fences: {other:?}"),
    };
    assert_eq!(rewritten, toks(&["w", "msg", "--", "--model=opus"]));
}

#[test]
fn a_plus_spelled_owned_flag_after_the_prompt_refuses_the_same_way() {
    let crate::spawn_bare::Boundary::Refuse(err) =
        boundary_rewrite(&plus_fold(&toks(&["w", "msg", "+dry-run=true"])))
    else {
        panic!("the folded owned flag refuses");
    };
    assert!(err.contains("--dry-run=true"), "{err}");
}

#[test]
fn a_plus_flag_before_the_prompt_keeps_the_boundary() {
    // The folded token reads as a flag, so the prompt starts after it
    // and the line stays Keep; the parse's own arms take it from here.
    assert_eq!(
        boundary_rewrite(&plus_fold(&toks(&["+model=opus", "fix"]))),
        crate::spawn_bare::Boundary::Keep
    );
}

#[test]
fn spawn_owned_classifies_the_two_vocabularies() {
    // Spawn behavior flags own themselves; harness passthrough never does.
    for owned in [
        "--name",
        "--as",
        "--substrate",
        "--cwd",
        "--node",
        "--promote",
        "--wait",
        "--print",
        "--prompt-file",
        "--route",
        "--account",
    ] {
        assert!(spawn_owned(owned), "{owned} is spawn-owned");
    }
    for passthrough in [
        "--model",
        "-m",
        "--effort",
        "--permission-mode",
        "--resume",
        "--yolo",
        "-Y",
    ] {
        assert!(!spawn_owned(passthrough), "{passthrough} is passthrough");
    }
    assert!(spawn_owned("--wait=5m"), "the glued owned form refuses too");
    assert!(!spawn_owned("--model=x"), "the glued passthrough rides");
}

/// A node with no stored command derives its seed from the lifecycle,
/// a named family press wins, a stored command keeps precedence, and a
/// user-only or unbanded node still refuses.
#[test]
fn node_seed_derives_without_stored_command() {
    let floor = crate::backlog_ready::DEFAULT_BLUEPRINT_FLOOR;
    let user_only = json!({"id": "x-7", "difficulty": "low", "tags": ["user-only"]});
    let cases: [(Value, Option<&str>, Result<(&str, Option<&str>), &str>); 9] = [
        (
            json!({"id": "x-1", "difficulty": "low"}),
            None,
            Ok(("/target", Some("/target"))),
        ),
        (
            json!({"id": "x-2", "difficulty": "high"}),
            None,
            Ok(("/blueprint", Some("/blueprint"))),
        ),
        (
            json!({"id": "x-2", "difficulty": "high"}),
            Some("/target"),
            Err("fno:blueprint subagent x-2"),
        ),
        (
            json!({"id": "x-3", "difficulty": "low", "dispatch_command": "/fno:fix"}),
            None,
            Ok(("/fno:fix", None)),
        ),
        (
            json!({"id": "x-4", "difficulty": "high", "dispatch_command": "/target"}),
            None,
            Ok(("/target", Some("/target"))),
        ),
        (
            json!({"id": "x-5", "difficulty": "high", "dispatch_verb": "/target"}), // verb-wording: allow (stored key)
            None,
            Ok(("/target", Some("/blueprint"))),
        ),
        (user_only.clone(), None, Err("user-only")),
        (user_only, Some("/target"), Err("user-only")),
        (json!({"id": "x-8"}), None, Err("x-8")),
    ];
    for (row, named, want) in cases {
        let got = node_seed_command(&row, floor, named);
        match (got, want) {
            (Ok((command, lifecycle)), Ok((want_cmd, want_life))) => {
                assert_eq!(command, want_cmd, "{row}");
                assert_eq!(lifecycle.0.as_deref(), want_life, "{row}");
            }
            (Err((e, code)), Err(needle)) => {
                assert!(e.contains(needle), "{row}: {e}");
                assert_eq!(code, 2, "{row}");
            }
            (got, want) => panic!("{row}: got {got:?}, want {want:?}"),
        }
    }
    assert_eq!(named_family_seed("/fno:target x-1", "x-1"), Some("/target"));
    assert_eq!(
        named_family_seed(" /blueprint  x-1 ", "x-1"),
        Some("/blueprint")
    );
    assert_eq!(named_family_seed("/fno:target x-2", "x-1"), None);
    assert_eq!(named_family_seed("/fno:target x-1 and more", "x-1"), None);
    assert_eq!(named_family_seed("/fno:fix x-1", "x-1"), None);
    assert_eq!(named_family_seed("", "x-1"), None);
}

#[test]
fn seed_fence_warning_names_the_corrected_form() {
    let line = seed_fence_warning(&toks(&["do", "X"]));
    assert!(line.contains("harness argv"), "{line}");
    assert!(
        line.contains("fno agent spawn --name <name> 'do X'"),
        "{line}"
    );
}

#[test]
fn the_lane_check_refuses_a_routed_lane_model_with_use_route() {
    let (params, cwd, _keep) = lane_fixture();
    let line = model_lane_refusal(&params, "claude", &cwd).expect("the incident refuses");
    assert!(
        line.contains("use --route zai-flash"),
        "the refusal names the lane: {line}"
    );
}

#[test]
fn the_lane_check_passes_native_and_routed_lines() {
    let (mut params, cwd, _keep) = lane_fixture();
    // A native model row (no route field) keeps the bare --model.
    params.insert("harness_args".into(), json!(["--model", "claude-sonnet-5"]));
    assert_eq!(model_lane_refusal(&params, "claude", &cwd), None);
    // An explicit --route disables the check.
    params.insert("route".into(), json!("zai-flash"));
    params.insert(
        "harness_args".into(),
        json!(["--model", "glm-5.3-flash[1m]"]),
    );
    assert_eq!(model_lane_refusal(&params, "claude", &cwd), None);
    // A model with no declared lane rides as before.
    params.insert("route".into(), Value::Null);
    params.insert("harness_args".into(), json!(["--model", "no-such-model"]));
    assert_eq!(model_lane_refusal(&params, "claude", &cwd), None);
}

/// A config carrying the incident's shape: the routed zai-flash
/// lane and a native claude-sonnet-5 row. The TempDir rides the return so
/// the config outlives the call.
fn lane_fixture() -> (Map<String, Value>, std::path::PathBuf, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join(".fno");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(
            cfg.join("config.toml"),
            "[[routing.models]]\nname = \"zai-flash\"\nharness = \"claude\"\nmodel = \"glm-5.3-flash[1m]\"\nroute = \"zai/glm-5.3-flash[1m]\"\n\n\
             [[routing.models]]\nname = \"claude-sonnet-5\"\nharness = \"claude\"\nmodel = \"claude-sonnet-5\"\n",
        ).unwrap();
    crate::agents_config::read_as_machine_file(&cfg.join("config.toml"));
    let params = params(&[
        ("provider", json!("claude")),
        ("substrate", json!("thread")),
        ("harness_args", json!(["--model", "glm-5.3-flash[1m]"])),
    ]);
    (params, tmp.path().to_path_buf(), tmp)
}

#[test]
fn the_launch_dir_decision_table() {
    // Fresh tree on a checked surface: the checkout, never the tree a
    // trust store has never seen. Every other combination lands in the
    // tree.
    let tree = Path::new("/wt/fresh");
    let checkout = Path::new("/repo");
    for (created, checked, expect) in [
        (true, true, checkout),
        (true, false, tree),
        (false, true, tree),
        (false, false, tree),
    ] {
        assert_eq!(
            node_launch_dir(created, checked, tree, checkout),
            expect,
            "created={created} checked={checked}"
        );
    }
    // A checkout identical to the tree (worktree policy never) reads as
    // the same path either way.
    assert_eq!(node_launch_dir(false, true, checkout, checkout), checkout);
}

#[test]
fn the_native_lane_receipt_names_the_worker_and_omits_the_unminted_short_id() {
    // The routed spawn answers the receipt, not a bare exit: the lead reads
    // stdout to find the worker it just named. The native lane mints no row
    // (it lands at the SessionStart adopt), so the line carries no short_id
    // and reads spawning rather than claiming an identity it does not have.
    let route = Route {
        env: Default::default(),
        provider: "zai".into(),
        model: "glm-5.3-flash".into(),
        effort: None,
        settings: String::new(),
        permission_mode: None,
        codex: None,
    };
    let line = native_receipt("t-question-cursor", &route);
    let v: Value = serde_json::from_str(&line).expect("the receipt must be valid JSON");
    // Whole-object equality, not per-key reads: the receipt is a wire contract,
    // so a key appearing or vanishing fails here and forces the decision. That
    // is also how the missing short_id is proved - no row exists yet, so none
    // may ride the line.
    assert_eq!(
        v,
        json!({
            "name": "t-question-cursor",
            "harness": "claude",
            "provider": "zai",
            "model": "glm-5.3-flash",
            "model_basis": "route",
            "status": "spawning",
        }),
        "the receipt carries exactly these keys: {line}"
    );
}
