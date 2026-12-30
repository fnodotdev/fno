use super::*;

/// The number-form id cases; the one header-shape test below runs them.
fn number_token_cases() {
    use fno_mail::address::{is_mail_hash, is_mail_id, is_mail_number};
    assert!(is_mail_hash("fmail-0badc0de1234") && !is_mail_number("fmail-0badc0de1234"));
    assert!(is_mail_number("fmail-87") && !is_mail_hash("fmail-87"));
    assert!(is_mail_id("fmail-87") && is_mail_id("fmail-123456789012"));
    assert!(!is_mail_id("fmail-") && !is_mail_id("fmail-8x") && !is_mail_id("msg-87"));
    assert!(is_header_line("`@candor \u{b7} fmail-87`"));
    assert!(is_header_line("`@candor \u{b7} fmail-87 \u{b7} hi`"));
    assert!(!is_header_line("`@candor \u{b7} fmail-12345678`"));
    assert!(!is_header_line("`@candor \u{b7} fmail-8x`"));
    assert_eq!(
        delivered_msg_id("`@candor \u{b7} fmail-9999999`\nbody").as_deref(),
        Some("fmail-9999999"),
        "an unnumbered number passes through as typed"
    );
}

#[test]
fn summaries_headers_classification_and_ids_hold_the_one_shape() {
    number_token_cases();
    the_reply_trailer_strips_only_as_the_last_line();
    // Summary: first sentence, 12-word cap, empty, sentenceless, fenced.
    assert_eq!(summary_of("Fix the gate. Then ship."), "Fix the gate.");
    assert_eq!(
        summary_of("one two three four five six seven eight nine ten eleven twelve thirteen"),
        "one two three four five six seven eight nine ten eleven twelve"
    );
    assert_eq!(summary_of("  "), "(empty)");
    assert_eq!(summary_of("no sentence end here"), "no sentence end here");
    assert_eq!(summary_of("```rust\ncode first"), "'''rust");
    assert_eq!(
        summary_of("J.N. Choi ships it today"),
        "J.N. Choi ships it today"
    );
    assert_eq!(summary_of("e.g. this stays whole"), "e.g. this stays whole");
    // The law form: a two-field header, no subject. Both spellings
    // round-trip; lookalikes still fail.
    let law = render_header(HeaderForm::Mention, "candor", "fmail-0badc0de1234", None);
    assert_eq!(law, "`@candor \u{b7} fmail-0badc0de1234`");
    assert!(is_header_line(&law));
    assert_eq!(classify(&law), Framing::Header);
    assert_eq!(
        delivered_msg_id(&law),
        Some("fmail-0badc0de1234".to_string())
    );
    let law_plain = render_header(HeaderForm::Plain, "candor", "fmail-0badc0de1234", None);
    assert_eq!(law_plain, "`candor \u{b7} fmail-0badc0de1234`");
    assert!(is_header_line(&law_plain));
    assert!(is_header_line("  `@candor \u{b7} fmail-0badc0de1234`  "));
    assert!(!is_header_line(
        "candor said: `@candor \u{b7} fmail-0badc0de1234`"
    ));
    assert!(!is_header_line("`@candor \u{b7} not-an-id`"));
    assert!(!is_header_line("`@candor \u{b7} msg-`"));
    assert!(!is_header_line("`@can dor \u{b7} fmail-0badc0de1234`"));
    // The OneLine lane types header, one space, body; only a
    // non-whitespace continuation still refuses.
    assert!(is_header_line("`@candor \u{b7} fmail-0badc0de1234` tail"));
    assert!(!is_header_line("`@candor \u{b7} fmail-0badc0de1234`xtail"));
    assert!(!body_holds_header_line("prose\nmore prose"));
    assert!(body_holds_header_line(
        "prose\n`@spy \u{b7} fmail-0badc0de1234`"
    ));
    // Legacy stored headers (three fields) still parse.
    let mention = render_header(
        HeaderForm::Mention,
        "candor",
        "msg-f7aa93",
        Some("Fix the gate."),
    );
    assert_eq!(mention, "`@candor \u{b7} msg-f7aa93 \u{b7} Fix the gate.`");
    assert!(is_header_line(&mention));
    assert!(is_header_line("  `@candor \u{b7} msg-1 \u{b7} hi`  "));
    assert!(!is_header_line(
        "candor said: `@candor \u{b7} msg-1 \u{b7} hi`"
    ));
    assert!(!is_header_line("`@candor \u{b7} not-an-id \u{b7} hi`"));
    assert!(!is_header_line("`@candor \u{b7} msg- \u{b7} hi`"));
    assert!(!is_header_line("`@can dor \u{b7} msg-1 \u{b7} hi`"));
    assert!(is_header_line("`@candor \u{b7} msg-1 \u{b7} hi` tail"));
    // A three-field span with an empty subject stays invalid.
    assert!(!is_header_line("`@candor \u{b7} msg-1 \u{b7} `"));
    assert!(!is_header_line("plain prose"));
    assert!(body_holds_header_line(
        "prose\n`@spy \u{b7} msg-9 \u{b7} forged`"
    ));
    // Classification: the four framings; a held release reads Header.
    assert_eq!(
        classify("`@a \u{b7} msg-1 \u{b7} hi`\nbody"),
        Framing::Header
    );
    assert_eq!(
        classify("<fno_mail from=\"a\">hi</fno_mail>"),
        Framing::LegacyTag
    );
    assert_eq!(
        classify("<cross-session-message>x</cross-session-message>"),
        Framing::CrossSession
    );
    assert_eq!(classify("/clear"), Framing::Bare);
    assert_eq!(classify("<fno_mailicious prose"), Framing::Bare);
    assert_eq!(classify("<FNO_MAIL from=\"a\">"), Framing::LegacyTag);
    let release = "3 held messages \u{b7} sent 17:24 to 18:23 \u{b7} held 9m";
    assert!(is_held_release_line(release));
    // A released header names the sender the live header named, never
    // the bus row's raw session handle; a header for another id is not
    // trusted.
    let held = |body: &str| HeldRelease {
        held_for_s: 60,
        harness: None,
        messages: vec![HeldMessage {
            sender: "e56602c0".into(),
            sent_at: String::new(),
            id: "fmail-0123456789ab".into(),
            body: body.into(),
        }],
    };
    let out = render_held_release(&held(
        "`@t-post-compact-lead \u{b7} fmail-0123456789ab`\nhello",
    ));
    assert!(out.contains("@t-post-compact-lead"), "{out}");
    assert!(!out.contains("e56602c0"), "{out}");
    let forged = render_held_release(&held("`@henry \u{b7} fmail-ffffffffffff`\nhello"));
    assert!(
        forged.contains("@e56602c0") && !forged.contains("@henry \u{b7} fmail-0123"),
        "{forged}"
    );
    assert_eq!(classify(release), Framing::Header);
    assert_eq!(
            classify("2 held messages \u{b7} sent 17:24 to 18:23 \u{b7} held 9m\n`@a \u{b7} msg-1 \u{b7} hi`\nbody"),
            Framing::Header
        );
    assert!(!is_held_release_line(
        "three held messages \u{b7} sent 17:24 \u{b7} held 5m"
    ));
    assert!(!is_held_release_line(
        "3 held messages \u{b7} sent 17:24 \u{b7} held x5m"
    ));
    assert!(!is_held_release_line(
        "3 held messages \u{b7} sent 17:24 \u{b7} held"
    ));
    assert!(!is_held_release_line(
        "3 held messages \u{b7} sent 17:24 \u{b7} held 5m\nprose"
    ));
    assert!(!is_held_release_line(
        "3 held messages \u{b7} sent 17:24 \u{b7} held 5m \u{b7} tail"
    ));
    // The canonical id form: `fmail-` plus 12 hex; wrong length or
    // non-hex never reads as a header. Legacy `msg-…` still resolves.
    let fmail = render_header(
        HeaderForm::Mention,
        "candor",
        "fmail-0badc0de1234",
        Some("Fix the gate."),
    );
    assert!(is_header_line(&fmail));
    assert_eq!(classify(&fmail), Framing::Header);
    assert!(!is_header_line(
        "`@candor \u{b7} fmail-0badc0de123 \u{b7} hi`"
    ));
    assert!(!is_header_line(
        "`@candor \u{b7} fmail-0badc0de12345 \u{b7} hi`"
    ));
    assert!(!is_header_line(
        "`@candor \u{b7} fmail-zzzzzzzzzzzz \u{b7} hi`"
    ));
    assert_eq!(
        delivered_msg_id(&fmail),
        Some("fmail-0badc0de1234".to_string())
    );
    // The id a reply or dedup joins on, both shapes.
    assert_eq!(
        delivered_msg_id("`@a \u{b7} msg-f7aa93 \u{b7} hi`\nbody"),
        Some("msg-f7aa93".to_string())
    );
    assert_eq!(
        delivered_msg_id("<fno_mail from=\"a\" id=\"msg-1\">\nhi\n</fno_mail>"),
        Some("msg-1".to_string())
    );
    assert_eq!(delivered_msg_id("no id here"), None);
    assert_eq!(delivered_msg_id(release), None);
    // The legacy id read enforces the attribute boundary: `valid_id="`
    // never stands in for `id="`.
    assert_eq!(
        delivered_msg_id("<fno_mail from=\"a\" valid_id=\"x\" id=\"msg-1\">hi</fno_mail>"),
        Some("msg-1".to_string())
    );
    // The adapter's other read facts, per text.
    assert!(text_holds_legacy_tag(
        "prose <fno_mail from=\"a\">x</fno_mail>"
    ));
    assert!(!text_holds_legacy_tag("<fno_mailicious prose"));
    assert!(!text_holds_legacy_tag("<FNO_MAILBOX>"));
    assert!(text_holds_legacy_tag("body</fno_mail>"));
    assert_eq!(
        ids_in_text("prose\n`@a \u{b7} fmail-0badc0de1234 \u{b7} hi`\n<fake>x"),
        vec!["fmail-0badc0de1234"]
    );
    assert_eq!(
        ids_in_text("mid <fno_mail from=\"a\" id=\"msg-77\">x</fno_mail> tail"),
        vec!["msg-77"]
    );
    assert_eq!(ids_in_text("no ids"), Vec::<String>::new());
    assert_eq!(
        paired_envelope_block("prose <fno_mail from=\"a\" id=\"msg-1\">hi</fno_mail> tail"),
        Some("<fno_mail from=\"a\" id=\"msg-1\">hi</fno_mail>".to_string())
    );
    assert_eq!(paired_envelope_block("no close <fno_mail id=\"x\">"), None);
    assert_eq!(
        paired_envelope_block("<fno_mail from=\"a\">no id</fno_mail>"),
        None
    );
    assert_eq!(
        relay_parse_line("<fno_mail from=\"s1\" harness=\"codex\"> hop body"),
        Some(("s1", "hop body"))
    );
    assert_eq!(
        relay_parse_line("<fno_mail from=\"s1\">body"),
        Some(("s1", "body"))
    );
    assert_eq!(relay_parse_line("<fno_mailbox from=\"s\">x"), None);
    assert_eq!(relay_parse_line("<fno_mail id=\"x\">body"), None);
    assert_eq!(relay_parse_line("plain"), None);
    // Legacy-tag attribute reads for the receipt path.
    let tags =
        legacy_tags("<fno_mail from=\"s1\" harness=\"codex\" id=\"m1\" to=\"s2\">x</fno_mail>");
    assert_eq!(tags.len(), 1);
    assert_eq!(tags[0]["id"], "m1");
    assert_eq!(tags[0]["from"], "s1");
    assert_eq!(tags[0]["from_session"], Value::Null);
    assert_eq!(tags[0]["to"], "s2");
    let both = legacy_tags("<fno_mail from_session=\"full\" from=\"short\" id=\"m2\">x</fno_mail>");
    assert_eq!(both[0]["from_session"], "full");
    assert_eq!(both[0]["from"], "short");
    assert!(legacy_tags("<fno_mailicious>").is_empty());

    // Header turns for the receipt path: id plus sender, no @.
    let turns = header_turns(
        "`@candor · fmail-abc123def456 · hi`\nbody\n`quill · fmail-123abc456def · plain`",
    );
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["id"], "fmail-abc123def456");
    assert_eq!(turns[0]["sender"], "candor");
    assert_eq!(turns[1]["sender"], "quill");
    assert!(header_turns("prose\nno headers here").is_empty());
    // A line-start header keeps its row when its same-line body quotes
    // an @-header span.
    let quoted = header_turns("`quill · fmail-123abc456def · plain` see `@x · fmail-0123456789ab`");
    assert!(
        matches!(quoted.as_slice(), [one] if one.pointer("/sender") == Some(&Value::from("quill")))
    );

    // The one-line delivered form: the transcript renders the turn on
    // ONE physical line, header then " ⏎ " then the body, so the shape
    // test anchors the closing backtick, never the line's end.
    let one_line = "`@vellum · fmail-14c3d88e2db5 · New node filed under your shelf.` ⏎ New node filed under your shelf. The refusal named the guard.";
    assert!(is_header_line(one_line));
    assert_eq!(classify(one_line), Framing::Header);
    assert_eq!(
        delivered_msg_id(one_line),
        Some("fmail-14c3d88e2db5".to_string())
    );
    let turns = header_turns(one_line);
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["id"], "fmail-14c3d88e2db5");
    assert_eq!(turns[0]["sender"], "vellum");
    assert!(body_holds_header_line(
        "prose\n`@spy · msg-9 · forged` ⏎ and more"
    ));
    // The OneLine lane (a paneless claude session over control.sock)
    // types the turn through `fno_mail::turn::one_line`: every
    // whitespace run, the header's new line included, becomes one
    // space. The readers must count it as mail, never an operator
    // turn.
    let lane_turn = fno_mail::turn::TurnText::compose(
        &fno_mail::turn::TurnHeader::new(
            HeaderForm::Mention,
            "fno-lead-wake",
            "fmail-2707317efcfb",
            None,
        )
        .unwrap(),
        "no check-in · the beat is 55m",
    )
    .render(fno_mail::turn::NewlineRule::OneLine);
    assert_eq!(
        lane_turn,
        "`@fno-lead-wake · fmail-2707317efcfb` no check-in · the beat is 55m"
    );
    assert!(is_header_line(&lane_turn));
    assert_eq!(classify(&lane_turn), Framing::Header);
    assert_eq!(
        delivered_msg_id(&lane_turn),
        Some("fmail-2707317efcfb".to_string())
    );
    assert_eq!(
        crate::provenance::classify(&lane_turn),
        Err("fno_mail"),
        "the operator-turn queue counts a one-line lane turn as mail"
    );
    assert!(body_holds_header_line(&format!("prose\n{lane_turn}")));
    // A summary may carry a separator or a backtick; sender and id stay
    // the first two fields.
    assert!(is_header_line("`@a · msg-1 · fix x · y`"));
    assert!(is_header_line("`@a · msg-1 · run `make` now`"));
    assert_eq!(
        delivered_msg_id("`@a · msg-1 · fix x · y`"),
        Some("msg-1".to_string())
    );

    // The third field: the sender's subject when one was given, else
    // the body's first sentence.
    assert_eq!(
        header_subject(Some("gate fix"), "Fix the gate."),
        "gate fix"
    );
    assert_eq!(header_subject(Some("  "), "Fix the gate."), "Fix the gate.");
    assert_eq!(
        header_subject(None, "Fix the gate. Then ship."),
        "Fix the gate."
    );
    assert_eq!(header_subject(None, ""), "(empty)");
    // The law's third-field rule: a bodied mail's header carries none;
    // a header-only mail keeps the subject, else the summary.
    assert_eq!(header_third_field(Some("gate fix"), "Fix the gate."), None);
    assert_eq!(
        header_third_field(Some("gate fix"), ""),
        Some("gate fix".to_string())
    );
    assert_eq!(header_third_field(None, "  "), Some("(empty)".to_string()));
    assert_eq!(
        header_third_field(None, "Ship it."),
        None,
        "a bodied mail drops the subject even when the sender gave one"
    );

    // An unmigrated legacy body reads as its inner text at render; the
    // bytes at rest only change when `chats migrate --envelopes` runs.
    assert_eq!(
        display_body("<fno_mail from=\"a\" id=\"fmail-0123456789ab\">Ship it.</fno_mail>"),
        "Ship it."
    );
    assert_eq!(
        display_body("`@a · fmail-0123456789ab · Ship it.`\nShip it. Then merge."),
        "Ship it. Then merge."
    );
    assert_eq!(
        display_body("`@a · fmail-0123456789ab · Ship it.`\nShip it.\nThen merge."),
        "Then merge."
    );
    assert_eq!(display_body("see <fno_mail> docs"), "see <fno_mail> docs");
}

#[test]
fn held_release_folds_repeats_and_the_validator_counts_through_folds() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-11-10T11:32:00Z").unwrap();
    let wake = |id: &str, sent: &str| HeldMessage {
        sender: "fno-lead-wake".into(),
        sent_at: sent.into(),
        id: id.into(),
        body: "no check-in · the beat is 55m".into(),
    };
    let unique = HeldMessage {
        sender: "henry".into(),
        sent_at: "2026-11-10T10:00:00Z".into(),
        id: "fmail-cccccccccccc".into(),
        body: "the one line that mattered".into(),
    };
    let release = HeldRelease {
        held_for_s: 60,
        harness: None,
        messages: vec![
            wake("fmail-0123456789ab", "2026-11-10T08:00:00Z"),
            wake("fmail-111111111111", "2026-11-10T09:33:00Z"),
            wake("fmail-222222222222", "2026-11-10T09:40:00Z"),
            unique,
        ],
    };
    let out = render_held_release_at(&release, now, str::to_string);
    assert!(out.starts_with("Mail: 4 held messages"), "{out}");
    let fold = "`fno-lead-wake x3, newest 112m, ids fmail-0123456789ab,fmail-111111111111,fmail-222222222222`";
    assert!(out.contains(fold), "{out}");
    assert_eq!(
        held_release_fold_ids(fold),
        vec![
            "fmail-0123456789ab",
            "fmail-111111111111",
            "fmail-222222222222"
        ]
    );
    assert!(
        out.contains("`@henry · fmail-cccccccccccc`\nthe one line that mattered\n"),
        "{out}"
    );
    let henry_at = out.find("@henry").unwrap();
    let fold_at = out.find("fno-lead-wake x3").unwrap();
    assert!(henry_at < fold_at, "{out}");
    assert!(is_held_release_turn(&out), "{out}");
    let rest = out.split_once('\n').unwrap().1;
    let mislabeled = format!("3 held messages · sent 17:24 · held 5m\n{rest}");
    assert!(!is_held_release_turn(&mislabeled), "{mislabeled}");
    assert!(!is_held_release_fold_line("`@a · fmail-0123456789ab`"));
    assert!(!is_held_release_line(fold));
    assert!(!is_header_line(fold));
    assert!(!is_held_release_fold_line("fno-lead-wake x3, newest 112m"));
    assert!(!is_held_release_fold_line("`fno-lead-wake x0, newest 5m`"));
    assert!(!is_held_release_fold_line("`fno-lead-wake x3, newest 5`"));
    assert!(!is_held_release_fold_line("`fno-lead-wake x3, newest 5x`"));
    assert!(!is_held_release_fold_line("`two words x3, newest 5m`"));
    assert!(body_holds_fold_line("hello\n`w x2, newest 3m`\nbye"));
    assert!(!body_holds_fold_line("hello\nplain prose"));
    // Same shape but a different sender never groups, and a sent_at
    // that never parses keeps both rendering whole.
    let twin = HeldRelease {
        held_for_s: 60,
        harness: None,
        messages: vec![
            HeldMessage {
                sender: "ada".into(),
                sent_at: String::new(),
                id: "fmail-dddddddddddd".into(),
                body: "no check-in · the beat is 55m".into(),
            },
            HeldMessage {
                sender: "bob".into(),
                sent_at: String::new(),
                id: "fmail-eeeeeeeeeeee".into(),
                body: "no check-in · the beat is 55m".into(),
            },
        ],
    };
    let twin_out = render_held_release_at(&twin, now, str::to_string);
    assert!(!twin_out.contains("x2"), "{twin_out}");
    assert!(is_held_release_turn(&twin_out));
}

fn the_reply_trailer_strips_only_as_the_last_line() {
    let trailer = reply_trailer("fmail-0badc0de1234");
    assert_eq!(trailer, "reply: fno mail reply --to fmail-0badc0de1234");
    assert_eq!(strip_reply_trailer(&format!("hello\n{trailer}")), "hello");
    assert_eq!(strip_reply_trailer(&format!("{trailer}\n")), "");
    let mid = format!("{trailer}\nmore");
    assert_eq!(strip_reply_trailer(&mid), mid);
    assert_eq!(strip_reply_trailer("hello"), "hello");
}

/// Stored notices render as one line per sender after the whole mail; a row
/// with no `routine` key renders whole.
#[test]
fn stored_rows_render_one_line_per_sender() {
    crate::mail_hold::tests::with_hold_env(|home| {
        let session = "d9daf3e8-1111-2222-3333-444455556666";
        let row = |id: &str, from: &str, body: &str, routine: bool| {
            let mut row = serde_json::json!({
                "id": id, "from": from, "to": session, "kind": "send",
                "body": body, "ts": "2026-12-29T10:00:00Z",
            });
            if routine {
                if let Some(fields) = row.as_object_mut() {
                    fields.insert("routine".into(), serde_json::json!(true));
                }
            }
            row
        };
        let render = |msgs: &[serde_json::Value]| {
            crate::mail_notify_self::pending(home, msgs, session, home, &[], false)
                .lines
                .join("\n")
        };
        let mut msgs = vec![
            row("fmail-aa", "fno/lead-settle", "stored one", true),
            row("fmail-bb", "peer", "live mail body", false),
            row("fmail-cc", "fno/lead-settle", "stored two", true),
            row("fmail-dd", "fno/lead-settle", "stored three", true),
            row("fmail-ee", "fno/notice-router", "lone\nstored", true),
        ];
        let out = render(&msgs);
        assert!(out.contains("--- from peer (2026-12-29T10:00:00Z)  id:fmail-bb ---"));
        assert!(out.contains("live mail body"));
        assert!(out.contains("`fno/lead-settle x3, newest "));
        assert!(out.contains("ids fmail-aa,fmail-cc,fmail-dd`"));
        assert!(out.contains("fno/notice-router: lone stored  id:fmail-ee"));
        assert!(!out.contains("stored one") && !out.contains("--- from fno/"));

        msgs.remove(1);
        let only = render(&msgs);
        assert!(!only.contains("--- from") && !only.contains("to answer one"));
    });
}
