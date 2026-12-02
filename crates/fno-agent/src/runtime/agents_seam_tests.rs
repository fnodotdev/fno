use super::*;

fn argv(tokens: &[&str]) -> Vec<String> {
    tokens.iter().map(|t| t.to_string()).collect()
}

/// Oracle: `fno.agents.rm_notice`.
#[test]
fn the_rm_notice_matches_the_python_oracle() {
    let golden: Vec<Value> = serde_json::from_str(include_str!(
        "../../tests/golden/agents_seam/rm_notice.json"
    ))
    .unwrap();
    for case in &golden {
        let row = &case["row"];
        assert_eq!(
            resume_handle_for(row).as_deref(),
            case["handle"].as_str(),
            "{row}"
        );
        assert_eq!(
            notice_for(row, "ignored").as_deref(),
            case["notice"].as_str(),
            "{row}"
        );
    }
    assert!(answer_consents(" YES\n") && !answer_consents("") && !answer_consents("n\n"));
    assert_eq!(
        rm_target_name(&argv(&["--audit-actor", "lead", "-F", "w1"])).as_deref(),
        Some("w1")
    );
    assert_eq!(rm_target_name(&argv(&["--", "w1"])), None);
}

#[test]
fn ask_reads_a_prompt_file_before_the_fence_and_refuses_two_prompts() {
    let file = std::env::temp_dir().join(format!("fno-ask-seed-{}.txt", std::process::id()));
    std::fs::write(&file, "--not a flag").unwrap();
    let path = file.to_string_lossy().into_owned();

    assert_eq!(
        shape_ask(argv(&["ask", "--prompt-file", &path, "--", "w1"])),
        Ok(argv(&["ask", "--message=--not a flag", "--", "w1"]))
    );
    assert_eq!(
        shape_ask(argv(&["ask", "w1", &format!("--prompt-file={path}")])),
        Ok(argv(&["ask", "w1", "--message=--not a flag"]))
    );
    assert_eq!(
        shape_ask(argv(&["ask", "--to-project", "p", "--prompt-file", &path])),
        Ok(argv(&[
            "ask",
            "--to-project",
            "p",
            "--message=--not a flag"
        ]))
    );
    assert_eq!(
        shape_ask(argv(&["ask", "w1", "hi", "--prompt-file", &path])),
        Err(1)
    );
    assert_eq!(
        shape_ask(argv(&["ask", "w1", "--message=hi", "--prompt-file", &path])),
        Err(1)
    );
    assert_eq!(
        shape_ask(argv(&["ask", "w1", "--prompt-file", "/no/such/fno-file"])),
        Err(1)
    );
    // No prompt file: every token rides through in place, a bare name included.
    assert_eq!(
        shape_ask(argv(&["ask", "w1", "--answer", "allow_once"])),
        Ok(argv(&["ask", "w1", "--answer", "allow_once"]))
    );
    std::fs::remove_file(&file).ok();
}
