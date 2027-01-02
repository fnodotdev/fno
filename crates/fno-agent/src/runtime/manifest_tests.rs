use super::*;

/// The footnote manifest reads the fnh TUI's own draw strings: the ask
/// band blocks, the busy line reads working, and an idle status line
/// matches nothing (AC7-ERR of the pane plan). A missed `blocked` types
/// over a live y/n ask; a false one only refuses the send.
#[test]
fn footnote_screen_rules_read_the_tui_ask_band_and_busy_line() {
    let ask = evaluate_screen_json(
        "footnote",
        "transcript scroll\n allow Bash ls?  [y] yes  [n] no",
    )
    .unwrap();
    assert_eq!(ask["state"], "blocked");
    assert_eq!(ask["rule_id"], "permission_ask");
    let busy =
        evaluate_screen_json("footnote", "model reply\nChurning… 12s  (esc to interrupt)").unwrap();
    assert_eq!(busy["state"], "working");
    assert_eq!(busy["rule_id"], "working_status");
    let idle = evaluate_screen_json(
        "footnote",
        "Churned for 4s · done 3:04 PM · 1.2k in · 300 out",
    )
    .unwrap();
    assert_eq!(idle["matched"], false);
}

/// fnh's redesigned consent band and the [a] always-allow variant of the
/// old band read blocked; a reply that prints the question line alone,
/// or an "allow" line without the y/n grammar, or a numbered reply list
/// beside the question line, matches nothing. Row strings are pinned by
/// fnh's own TUI tests, where the caret ❯ sits on the selected option.
#[test]
fn footnote_screen_rules_read_the_consent_band_and_always_variant() {
    let caret_one = evaluate_screen_json(
        "footnote",
        "transcript scroll\n Bash ls\n Do you want to proceed?\n ❯ 1. Yes\n   2. No",
    )
    .unwrap();
    assert_eq!(caret_one["state"], "blocked");
    assert_eq!(caret_one["rule_id"], "permission_ask");
    let caret_two = evaluate_screen_json(
        "footnote",
        " Bash ls\n Do you want to proceed?\n   1. Yes\n ❯ 2. Yes, always allow Bash(ls)\n   3. No",
    )
    .unwrap();
    assert_eq!(caret_two["state"], "blocked");
    assert_eq!(caret_two["rule_id"], "permission_ask");
    let caret_three = evaluate_screen_json(
        "footnote",
        " Bash ls\n Do you want to proceed?\n   1. Yes\n   2. Yes, always allow Bash(ls)\n ❯ 3. No",
    )
    .unwrap();
    assert_eq!(caret_three["state"], "blocked");
    assert_eq!(caret_three["rule_id"], "permission_ask");
    let two_row = evaluate_screen_json(
        "footnote",
        " Bash ls\n Do you want to proceed?\n   1. Yes\n ❯ 2. No",
    )
    .unwrap();
    assert_eq!(two_row["state"], "blocked");
    let wrapped = evaluate_screen_json(
            "footnote",
            " Do you want to proceed?\n   1. Yes\n   2. Yes, always allow Bash(sleep 15:*)\n      Bash(wc -l notes.txt)\n      Bash(cargo test:*)\n      Bash(git status:*)\n      Bash(ls -la:*)\n      Bash(cat notes:*)\n      Bash(dmesg:*)\n   3. No",
        )
        .unwrap();
    assert_eq!(wrapped["state"], "blocked");
    let always = evaluate_screen_json(
        "footnote",
        " allow Bash ls?  [y] yes  [a] Always allow Bash(ls)  [n] no",
    )
    .unwrap();
    assert_eq!(always["state"], "blocked");
    assert_eq!(always["rule_id"], "permission_ask");
    let question_only =
        evaluate_screen_json("footnote", "model reply\n Do you want to proceed?").unwrap();
    assert_eq!(question_only["matched"], false);
    let plain_allow = evaluate_screen_json("footnote", " allow Bash ls?  [y] yes").unwrap();
    assert_eq!(plain_allow["matched"], false);
    let reply_list = evaluate_screen_json(
            "footnote",
            "I can do that.\n Do you want to proceed?\n\nSteps:\n  1. Edit the file\n  2. Run the tests\n  3. Push",
        )
        .unwrap();
    assert_eq!(reply_list["matched"], false);
}

fn view(text: &str) -> ScreenView<'_> {
    ScreenView {
        visible_text: text,
        cursor_row: 0,
        cursor_col: 0,
        osc_title: None,
        osc_progress: None,
    }
}

#[test]
fn parses_fields_and_sorts_by_priority_desc() {
    let m = Manifest::parse(
        r#"
            min_engine_version = 2
            [[rule]]
            id = "low"
            state = "idle"
            priority = 10
            region = "whole_recent"
            gate = { contains = "x" }
            [[rule]]
            id = "high"
            state = "working"
            priority = 100
            region = "whole_recent"
            gate = { contains = "y" }
            "#,
    )
    .unwrap();
    assert_eq!(m.min_engine_version, 2);
    assert_eq!(m.rules().len(), 2);
    assert_eq!(m.rules()[0].id, "high", "highest priority sorts first");
    assert_eq!(m.rules()[1].id, "low");
}

// AC-E6-5: highest-priority match wins. A "yes" in scrollback must NOT fake a
// permission prompt because the live-region rule out-prioritizes it.
#[test]
fn highest_priority_match_wins_over_scrollback() {
    let m = Manifest::parse(
        r#"
            [[rule]]
            id = "scrollback_yes"
            state = "blocked"
            priority = 100
            region = "whole_recent"
            gate = { contains = "yes" }
            [[rule]]
            id = "live_prompt"
            state = "idle"
            priority = 900
            region = "bottom_non_empty_lines(1)"
            gate = { line_regex = "^\\s*❯" }
            "#,
    )
    .unwrap();
    // "yes" is up in scrollback; the live composer shows the idle prompt.
    let screen = "I said yes earlier\nlots of reply text\n  ❯ ";
    let v = m.evaluate(&view(screen)).unwrap();
    assert_eq!(v.state, "idle", "live-region rule beats scrollback match");
    assert_eq!(v.rule_id, "live_prompt");
}

#[test]
fn gate_all_any_not_compose() {
    let m = Manifest::parse(
            r#"
            [[rule]]
            id = "blocked_form"
            state = "blocked"
            priority = 980
            region = "whole_recent"
            gate = { all = [ { contains = "enter to select" }, { contains = "esc to cancel" }, { not = { contains = "esc to interrupt" } } ] }
            "#,
        )
        .unwrap();
    // all three sub-gates satisfied
    assert!(m
        .evaluate(&view("press enter to select, esc to cancel"))
        .is_some());
    // missing "esc to cancel" -> all() fails
    assert!(m.evaluate(&view("enter to select something")).is_none());
    // the not() clause: an interrupt hint present -> blocked rule must NOT fire
    assert!(m
        .evaluate(&view("enter to select, esc to cancel, esc to interrupt"))
        .is_none());
}

#[test]
fn empty_composite_gate_is_rejected_not_fail_open() {
    // `all = []` is vacuously true and would pin its state on every screen.
    // Both empty `all` and empty `any` must be parse errors.
    for body in ["all = []", "any = []"] {
        let err = Manifest::parse(&format!(
                "[[rule]]\nid = \"r\"\nstate = \"x\"\npriority = 1\nregion = \"whole_recent\"\ngate = {{ {body} }}\n"
            ))
            .unwrap_err();
        assert!(
            matches!(err, ManifestError::BadGate { rule } if rule == "r"),
            "{body} should be rejected"
        );
    }
}

// ---- E6.3: bundled rule files (claude/codex/gemini) ----

fn bundled(agent: &str) -> Manifest {
    Manifest::parse(bundled_manifest(agent).expect("bundled manifest exists"))
        .expect("bundled manifest parses")
}

#[test]
fn bundled_manifests_all_parse() {
    // Every bundled agent must parse, carry rules, and evaluate against a
    // synthetic view without panicking (AC-happy). This is the
    // parse-coverage guard the domain pitfall calls for: a leftover reference-
    // only key (unknown region/field/root key) fails loud here, NAMING the
    // file (AC-error) rather than silently shipping a dead manifest.
    // added agy + opencode; grew the roster to full-roster parity.
    let synthetic = view("some scrollback\nesc to interrupt\n\u{276f} ");
    for agent in [
        "claude",
        "codex",
        "gemini",
        "agy",
        "opencode", // pre-change
        "amp",
        "cline",
        "cursor",
        "devin",
        "droid",
        "copilot",
        "grok",
        "hermes",
        "kilo",
        "kimi",
        "kiro",
        "pi",
        "qodercli",     //
        "cursor-agent", // the pinned CLI harness manifest
    ] {
        let src = bundled_manifest(agent).unwrap_or_else(|| panic!("{agent} is bundled"));
        let m =
            Manifest::parse(src).unwrap_or_else(|e| panic!("{agent}.toml failed to parse: {e:?}"));
        assert!(!m.rules().is_empty(), "{agent}.toml has rules");
        // Must not panic (regexes compiled at parse; this exercises evaluate).
        let _ = m.evaluate(&synthetic);
    }
    // pi reads idle on both logins: an API key paints no cost and no "(sub)".
    let pi = bundled("pi");
    for bar in [
        "0.0%/1.0M (auto)   claude-opus-5-5 \u{2022} medium",
        "$0.088 (sub) 2.7%/272k (auto)   gpt-5.5",
    ] {
        let rule = pi.evaluate(&view(bar)).map(|v| v.rule_id);
        assert_eq!(rule, Some("idle_status_bar"), "{bar}");
    }
    // A genuinely-unhosted harness still resolves to None (the fail-loud
    // guard, mirrors readiness OQ#9: no fail-open default). goose is a real
    // coding CLI we deliberately do not bundle a manifest for.
    assert!(bundled_manifest("goose").is_none(), "unknown agent -> None");
}

// A live permission prompt outranks an idle composer box drawn beneath it:
// badging `idle` while a prompt is up would be a false-ready (forbidden).
#[test]
fn ac_e6_5_claude_permission_prompt_outranks_idle_box() {
    // Footers measured on live screens that take keys; an idle footer is not one.
    for (agent, footer, blocked) in [
        (
            "claude",
            "↓ to navigate · ↑ to switch tabs · esc to go back",
            true,
        ),
        (
            "claude",
            "↑/↓ to navigate · enter to open · esc to close",
            true,
        ),
        ("claude", "↓ to navigate · / to search · n to close", true),
        ("codex", "enter select · esc back", true),
        ("claude", "enter to save · esc\n  to cancel", true),
        ("codex", "t trust all · enter review · esc close", true),
        ("codex", "← for agents · ? for shortcuts", false),
        ("claude", "⏵⏵ auto mode on (shift+tab to cycle)", false),
    ] {
        let screen = crate::readiness::ScreenView {
            visible_text: footer,
            cursor_row: 0,
            cursor_col: 0,
            osc_title: Some("\u{2802} working"),
            osc_progress: None,
        };
        assert_eq!(bundled(agent).any_blocked(&screen), blocked, "{footer}");
    }
    // Only an open composer takes text; an unread screen keeps the mail.
    let rule = "─".repeat(40);
    for (agent, frame, open) in [
        (
            "claude",
            format!("{rule}\n❯ \n{rule}\n  status\n  ⏵⏵ auto"),
            true,
        ),
        (
            "codex",
            format!("{rule}\n› Ask Codex to do anything\n{rule}\n  model\n  ← for agents"),
            true,
        ),
        // 53 columns, with a person's status line that wraps.
        (
            "codex",
            format!("{rule}\n› Ask Codex to do anything\n{rule}\n  model · dir\n  · main\n  · Context 100% left\n  · limit 90%\n  ← for agents"),
            true,
        ),
        // No border line, and a status line that wraps.
        (
            "codex",
            "› Ask Codex to do anything\n  model · ~/work/my-online-shop\n  -with-stock\n  · main\n  ← for agents".to_string(),
            true,
        ),
        // A sent message in the history is not the composer.
        (
            "codex",
            "› fix the build\n  one\n  two\n  three\n  four".to_string(),
            false,
        ),
        (
            "codex",
            "  Select Model\n› 1. one\n  2. two\n  enter select · esc back".to_string(),
            false,
        ),
        (
            "claude",
            "  Settings\n  ❯ Model\n  esc to close".to_string(),
            false,
        ),
        ("claude", String::new(), false),
    ] {
        let screen = crate::readiness::ScreenView {
            visible_text: &frame,
            cursor_row: 0,
            cursor_col: 0,
            osc_title: None,
            osc_progress: None,
        };
        assert_eq!(bundled(agent).composer_open(&screen), open, "{frame}");
    }
    // Both rules match this footer; the form rule must name it.
    let manifest = bundled("claude");
    let form = crate::readiness::ScreenView {
        visible_text: "enter to select · esc to cancel",
        cursor_row: 0,
        cursor_col: 0,
        osc_title: None,
        osc_progress: None,
    };
    let winner = manifest.evaluate(&form).map(|v| v.rule_id);
    assert_eq!(winner, Some("live_blocked_form"));
    let m = bundled("claude");
    // A permission prompt with the composer box still rendered below it.
    let screen = "do you want to proceed?\n\
                      1. Yes\n\
                      2. No\n\
                      \u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}\n\
                      \u{2502} \u{276f} type \u{2502}\n\
                      \u{2570}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256f}";
    let v = m.evaluate(&view(screen)).expect("a rule matches");
    assert_eq!(
        v.state, "blocked",
        "permission prompt must beat the idle box"
    );
    assert_eq!(v.rule_id, "permission_prompt");
    // Another question counts only with a selected option line.
    let edit = "Do you want to make this edit to a.rs?\n \u{276f} 1. Yes\n   2. No";
    let v = m.evaluate(&view(edit)).expect("a rule matches");
    assert_eq!(v.rule_id, "permission_prompt");
    let rule = "\u{2500}".repeat(20);
    let prose = format!("Do you want to merge?\n  1. Yes\n  2. No\n{rule}\n\u{276f} \n{rule}");
    let v = m.evaluate(&view(&prose)).expect("a rule matches");
    assert_eq!(
        v.state, "idle",
        "prose over an empty composer is not a prompt"
    );
    // Menus read as such whatever their footer says; a permission box
    // with the same "esc to cancel" keeps its own id.
    for (screen, id) in [
        ("\u{276f} 1. Postgres\n  2. SQLite\n  enter to select \u{b7} esc to cancel", "live_blocked_form"),
        ("  2. SQLite\n\u{276f} 3. half a thought\n  enter to submit \u{b7} esc to cancel", "live_blocked_form"),
        ("Exit plan mode?\n\u{276f} 1. Yes\n  2. No\n  enter to confirm \u{b7} esc to cancel", "live_blocked_form"),
        ("Do you want to proceed?\n\u{276f} 1. Yes\n  2. No\n  tab to amend \u{b7} esc to cancel", "permission_prompt"),
    ] {
        let v = m.evaluate(&view(screen)).expect("a rule matches");
        assert_eq!(v.rule_id, id, "{screen}");
    }
    // Measured screens: the plan approval, and a long menu at 61 columns.
    let plan = "   Would you like to proceed?\n   \u{276f} 1. Yes, and use auto mode\n     \
                2. Yes, manually approve edits\n     3. Tell Claude what to change\n        \
                shift+tab to approve with this feedback\n\n   ctrl+g to edit in Vim \u{b7} \
                \u{2026}quiet-grove.md \u{b7} esc to cancel\n\u{2500}\u{2500}\u{2500} zpo156 \u{2500}";
    let long_menu = "  Ask \u{b7} Database\n\n  \u{2502} Which database should the shop use for orders and\n  \
        \u{2502} payments?\n  \u{276f} 1. Postgres\n       A server of its own. It handles many people at once\n       \
        and needs somebody to look after backups and\n       updates.\n    2. SQLite\n       \
        One file next to the program. Nothing to run, but\n       only one writer at a time, so busy hours can be\n       \
        slow.\n    3. MySQL\n       A server of its own. Many hosts offer it ready made,\n       \
        and the shop software we looked at supports it.\n    4. Keep the files\n       \
        No database for now. Orders stay in plain files and\n       we decide again when there are more than a hundred a\n       \
        day.\n    5. Type something else\n\n  \u{2191}/\u{2193} to navigate \u{b7} enter to select \u{b7} esc to cancel\n\
        \u{2500}\u{2500}\u{2500} zml130 \u{2500}";
    let narrow = plan.replace("esc to cancel", "esc to\n   cancel");
    for screen in [plan, long_menu, narrow.as_str()] {
        let v = m.evaluate(&view(screen)).expect("a rule matches");
        assert_eq!(v.rule_id, "live_blocked_form", "{screen}");
    }
    let quoted = format!("{long_menu}\n{rule}\n\u{276f} \n{rule}");
    let v = m.evaluate(&view(&quoted)).expect("a rule matches");
    assert_eq!(v.state, "idle", "a menu in scrollback is not a menu");
}

// AC2-ERR: an adaptation that leaves a unknown source key in the TOML
// fails loud at parse (our fail-closed parser) - the bad port never ships.

// ----: answer grammar + fail-closed extractor ----

fn blocked_answer_manifest() -> Manifest {
    Manifest::parse(
        r#"
            [[rule]]
            id = "perm"
            state = "blocked"
            priority = 900
            region = "bottom_non_empty_lines(8)"
            gate = { contains = "proceed?" }
            [rule.answer]
            option = '^\s*\x{276f}?\s*(?P<idx>[0-9])\.\s+(?P<label>.+?)\s*$'
            send = "digit"
            "#,
    )
    .unwrap()
}

// AC3-HP: a clean numbered menu yields one option per line with pinned digit
// keystrokes, a display-only prompt, region_lines, and a blake3 fingerprint
// over the exact region text the server will re-read.
#[test]
fn xc929_extract_answer_clean_numbered_menu() {
    let m = blocked_answer_manifest();
    // No blank lines, so the bottom_non_empty_lines(8) region == the screen.
    let screen = "Do you want to proceed?\n  ❯ 1. Yes\n  2. No";
    let (v, ans) = m.evaluate_answerable(&view(screen)).unwrap();
    assert_eq!(v.state, "blocked");
    let ans = ans.expect("a clean numbered menu is answerable");
    assert_eq!(ans.options.len(), 2);
    assert_eq!(ans.options[0].idx, "1");
    assert_eq!(ans.options[0].label, "Yes");
    assert_eq!(ans.options[0].keystroke, b"1");
    assert_eq!(ans.options[1].idx, "2");
    assert_eq!(ans.options[1].label, "No");
    assert_eq!(ans.options[1].keystroke, b"2");
    assert_eq!(ans.region_lines, 8);
    assert_eq!(ans.prompt, "Do you want to proceed?");
    // Fingerprint is blake3 over the region join (the server re-hashes this).
    assert_eq!(ans.fingerprint, *blake3::hash(screen.as_bytes()).as_bytes());
}

// (codex review P2): a model reply that PRINTS "Do you trust …" plus a
// plain numbered list while idle must NOT become answerable - only a live menu
// draws the "›" selector before a digit. The gate's required marker is what
// stops the response list from injecting "1"/"2" into the idle composer.
#[test]
fn x5103_codex_model_printed_list_is_not_a_false_trust_prompt() {
    let m = bundled("codex");
    let screen = "The permission flow. Do you trust the folder? Options:\n\
            1. Yes, it loads config\n  2. No, sandboxed\n\u{203a} ";
    let (v, ans) = m.evaluate_answerable(&view(screen)).unwrap();
    assert_ne!(
        v.rule_id, "trust_prompt",
        "a printed list without the › selector must not fire trust_prompt"
    );
    assert!(ans.is_none(), "no live menu -> not answerable");
}

// A model reply that PRINTS the footer phrase over a plain numbered list
// must not fire: the gate also requires the `option N/M` header or the
// `tab to add notes` hint, which only a live dialog draws.
#[test]
fn xd27e_codex_question_prompt_prose_footer_is_not_a_dialog() {
    let m = bundled("codex");
    let screen = "Plan draft:\n\
            \u{203a} 1. Ship the parser\n\
              2. Ship the renderer\n\
            When the form is complete press enter to submit answer";
    // No rule matching at all is the expected outcome; any rule that
    // does match must not be question_prompt or carry an answer.
    if let Some((v, ans)) = m.evaluate_answerable(&view(screen)) {
        assert_ne!(
            v.rule_id, "question_prompt",
            "a printed footer phrase without the option markers must not fire"
        );
        assert!(ans.is_none(), "no live dialog -> not answerable");
    }
}

#[test]
fn manifest_eval_unknown_harness_fails_loud() {
    let err = evaluate_screen_json("unknown", "❯ ").unwrap_err();
    assert!(err.contains("unknown"));
}
