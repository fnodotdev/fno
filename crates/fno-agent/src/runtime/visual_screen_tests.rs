use super::*;

fn write_png(path: &Path, w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) {
    let px: Vec<u8> = (0..h)
        .flat_map(|y| {
            let f = &f;
            (0..w).flat_map(move |x| f(x, y))
        })
        .collect();
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&px).unwrap();
}

#[test]
fn real_shot_names_pair_whatever_token_the_main_side_wears() {
    let names = [
        "x-0000-settings-dark.png",
        "x-0000-settings-before-dark.png",
        "x-0000-connections-main-dark.png",
        "x-0000-connections-dark.png",
        "x-0000-stray.png",
    ]
    .map(String::from);
    let (pairs, loose) = pair_shots(&names, None);
    let views: Vec<&str> = pairs.iter().map(|p| p.view.as_str()).collect();
    assert_eq!(views, ["x-0000-connections-dark", "x-0000-settings-dark"]);
    assert_eq!(loose, ["x-0000-stray.png"]);
}

#[test]
fn names_only_patches_read_true_and_rendered_edits_read_false() {
    assert!(names_only_patch("@@ @@\n-// box\n+// machine\n context\n"));
    let rename = "@@ @@\n-let tab_row = draw(\"Fleet\", Color::Red);\n+let pane_row = draw(\"Fleet\", Color::Red);\n";
    assert!(names_only_patch(rename));
    assert!(!names_only_patch(
        "@@ @@\n-let a = draw(\"box\");\n+let a = draw(\"machine\");\n"
    ));
    assert!(!names_only_patch(
        "@@ @@\n-x.fg(Color::Red);\n+x.fg(Color::Blue);\n"
    ));
    assert!(!names_only_patch("@@ @@\n-let w = 4;\n+let w = 5;\n"));
    // A reorder moves pixels; a swap to an existing binding is not a rename.
    assert!(!names_only_patch("@@ @@\n-a(1);\n-b(2);\n+b(2);\n+a(1);\n"));
    assert!(!names_only_patch(
        "@@ @@\n context(wide);\n-pane(narrow);\n+pane(wide);\n"
    ));
    assert!(!names_only_patch(""));
}

#[test]
fn prep_boxes_a_changed_pair_and_the_gate_reads_the_critique_by_state() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    write_png(&d.join("x-1-a-before-dark.png"), 8, 8, |_, _| {
        [0, 0, 0, 255]
    });
    write_png(&d.join("x-1-a-dark.png"), 8, 8, |x, y| {
        if x == 3 && y == 2 {
            [255; 4]
        } else {
            [0, 0, 0, 255]
        }
    });
    write_png(&d.join("x-1-b-before-light.png"), 4, 4, |_, _| [9; 4]);
    write_png(&d.join("x-1-b-light.png"), 4, 4, |_, _| [9; 4]);
    let shots = [
        "x-1-a-before-dark.png",
        "x-1-a-dark.png",
        "x-1-b-before-light.png",
        "x-1-b-light.png",
        "x-1-c-dark.png",
    ]
    .map(String::from);
    let mut c = prep("x-1", "h1", &shots, d);
    assert_eq!(c.views.len(), 2);
    assert!(!c.views[0].identical && c.views[0].boxed.is_some());
    assert!(c.views[1].identical && c.views[1].boxed.is_none());
    assert_eq!(c.left.len(), 1);
    assert!(d.join("x-1-shots/boxed/x-1-a-dark.png").exists());

    let write = |c: &Critique| {
        std::fs::write(
            d.join("x-1-critique.json"),
            serde_json::to_string(c).unwrap(),
        )
        .unwrap()
    };
    let rules = vec!["Spacing".to_string()];
    write(&c);
    assert!(matches!(
        read_critique(d, "x-1", "h1", &rules),
        CritiqueRead::Unfilled(_)
    ));
    assert!(matches!(
        read_critique(d, "x-1", "h2", &rules),
        CritiqueRead::Missing
    ));
    c.critic = Some(Stamp {
        agent: "design-critic".into(),
        ran_at: String::new(),
    });
    c.checked = vec!["spacing".into()];
    c.findings = vec![Finding {
        view: "a".into(),
        region: "top".into(),
        rule: "Spacing".into(),
        severity: "medium".into(),
        fix: String::new(),
    }];
    write(&c);
    assert!(matches!(
        read_critique(d, "x-1", "h1", &rules),
        CritiqueRead::Ready(_)
    ));
    c.findings[0].severity = "high".into();
    write(&c);
    assert!(matches!(
        read_critique(d, "x-1", "h1", &rules),
        CritiqueRead::High(_)
    ));
    c.findings[0].rule = "Taste".into();
    write(&c);
    assert!(matches!(
        read_critique(d, "x-1", "h1", &rules),
        CritiqueRead::Unfilled(_)
    ));
}

#[test]
fn head_keyed_names_pair_across_rounds() {
    let base = "313522b78d12";
    let round1 = "aaaa1111aaaa";
    let round2 = "bbbb2222bbbb";
    let names = [
        format!("x-1-{base}-chat-before-dark.png"),
        format!("x-1-{base}-chat-before-light.png"),
        format!("x-1-{round1}-chat-after-dark.png"),
        format!("x-1-{round1}-chat-after-light.png"),
        format!("x-1-{round2}-chat-after-dark.png"),
        format!("x-1-{round2}-chat-after-light.png"),
    ]
    .map(String::from);
    // Round two: the after side matching the new head pairs the base
    // before side; the older round's after shots go loose, on disk.
    let (pairs, loose) = pair_shots(&names, Some("bbbb2222bbbb999999"));
    assert_eq!(pairs.len(), 2);
    assert!(pairs.iter().all(|p| p.after.contains(round2)));
    assert!(pairs.iter().all(|p| p.before.contains(base)));
    assert_eq!(
        loose,
        [
            format!("x-1-{round1}-chat-after-dark.png"),
            round1_loose_light(&names),
        ]
    );
}

fn round1_loose_light(names: &[String]) -> String {
    names
        .iter()
        .find(|n| n.contains("chat-after-light") && n.contains("aaaa1111aaaa"))
        .unwrap()
        .clone()
}

#[test]
fn a_stale_head_never_pairs_into_the_new_critique() {
    let base = "313522b78d12";
    let names = [
        format!("x-1-{base}-chat-before-dark.png"),
        format!("x-1-aaaa1111aaaa-chat-after-dark.png"),
    ]
    .map(String::from);
    // The requested head has no saved after shot: the pair must not
    // form, so the critique cannot describe another head's paint.
    let (pairs, loose) = pair_shots(&names, Some("bbbb2222bbbb999999"));
    assert!(pairs.is_empty());
    assert_eq!(loose.len(), 2);
}

#[test]
fn untagged_legacy_names_still_pair_under_a_head() {
    let names = [
        "x-1-chat-before-dark.png".to_string(),
        "x-1-chat-after-dark.png".to_string(),
    ];
    let (pairs, loose) = pair_shots(&names, Some("bbbb2222bbbb999999"));
    assert_eq!(pairs.len(), 1);
    assert_eq!(
        pairs.first().map(|p| p.view.as_str()),
        Some("x-1-chat-dark")
    );
    assert!(loose.is_empty());
}

#[test]
fn head12_cuts_at_twelve_bytes_never_mid_character() {
    assert_eq!(head12("313522b78d12abc"), "313522b78d12");
    assert_eq!(head12("short"), "short");
    // A mixed-width multibyte head value cuts early instead of slicing
    // mid-character: any prefix is fine, never a panic.
    let cut = head12("aéé日aéé日");
    assert!(cut.len() <= 12);
    assert!("aéé日aéé日".starts_with(cut));
}

#[test]
fn is_head_token_reads_only_a_full_hex_token() {
    assert!(is_head_token("313522b78d12"));
    assert!(!is_head_token("before"));
    assert!(!is_head_token("dark"));
    assert!(!is_head_token("chat"));
    // A shorter or longer hex run is not a head token: node suffixes and
    // full 40-char shas do not strip out of a name.
    assert!(!is_head_token("bed8"));
    assert!(!is_head_token("313522b78d123456789012345678901234567890"));
}
