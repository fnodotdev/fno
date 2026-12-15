use super::super::fake::{bash, Fake};
use super::super::git_gate::approval_flag;
use super::super::{judge_verdict, judge_with, Ctx, Verdict};
use super::*;

fn ctx<'a>(dir: &Path, fake: &'a Fake) -> Ctx<'a> {
    Ctx {
        home: dir.join("home"),
        cwd: dir.to_path_buf(),
        probes: fake,
    }
}

fn feature(dir: &Path) -> Fake {
    Fake {
        branch: Some("feature/x".into()),
        stamps: dir.join("stamps"),
        ..Fake::default()
    }
}

#[test]
fn a_push_hidden_in_a_script_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("build.sh"),
        "#!/bin/bash\n# stage\nset -e\ngit push origin main\n",
    )
    .unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    for cmd in [
        "bash build.sh",
        "/bin/bash build.sh",
        "bash -x build.sh",
        "bash < build.sh",
        "sh build.sh",
        "zsh build.sh",
        // An option's value is never the script path.
        "bash -o pipefail build.sh",
        "bash -euo pipefail build.sh",
        // An interactive shell ignores -n, so the lines still run.
        "bash -n -i build.sh",
    ] {
        let refusal = judge_with(&bash(cmd), &c).unwrap_or_else(|| panic!("allowed: {cmd}"));
        assert!(
            refusal.contains("BLOCKED: Direct push to protected branch"),
            "{cmd}: {refusal}"
        );
        assert!(
            refusal.contains("comes from the script `build.sh`"),
            "{cmd}: {refusal}"
        );
    }
}

#[test]
fn a_push_hidden_one_script_deeper_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("outer.sh"), "bash inner.sh\n").unwrap();
    std::fs::write(dir.path().join("inner.sh"), "git push origin main\n").unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let refusal = judge_with(&bash("bash outer.sh"), &c).unwrap();
    assert!(
        refusal.contains("BLOCKED: Direct push to protected branch"),
        "{refusal}"
    );
}

#[test]
fn a_push_fed_to_a_bare_runner_by_heredoc_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    for cmd in [
        "bash <<'EOF'\ngit push origin main\nEOF",
        "sh <<EOF\ngit push origin main\nEOF",
        "bash -s <<'EOF'\ngit push origin main\nEOF",
        // A bare `-` ends the options and reads stdin; it is no script path.
        "bash - <<'EOF'\ngit push origin main\nEOF",
        "bash <<<'git push origin main'",
    ] {
        let refusal = judge_with(&bash(cmd), &c).unwrap_or_else(|| panic!("allowed: {cmd}"));
        assert!(
            refusal.contains("BLOCKED: Direct push to protected branch"),
            "{cmd}: {refusal}"
        );
    }
}

#[test]
fn an_unreadable_script_warns_and_proceeds() {
    let dir = tempfile::tempdir().unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let warns = |cmd: &str, needle: &str| {
        let verdict = judge_verdict(&bash(cmd), &c);
        assert!(
            matches!(&verdict, Verdict::Warn(text) if text.contains(needle)),
            "{cmd}: {verdict:?}"
        );
    };
    // Binary
    std::fs::write(dir.path().join("bin.sh"), b"\x00\x01trick").unwrap();
    warns("bash bin.sh", "NUL");
    // Not a regular file (a directory named like a script)
    std::fs::create_dir(dir.path().join("dir.sh")).unwrap();
    warns("bash dir.sh", "not a regular file");
    // Oversized
    std::fs::write(dir.path().join("big.sh"), vec![b'a'; (1 << 20) + 1]).unwrap();
    warns("bash big.sh", "read cap");
}

#[test]
fn a_readable_push_outranks_an_unreadable_sibling() {
    // One command, two runner segments: a readable script showing a
    // push refuses, and the block outranks the unreadable sibling's
    // warning.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("push.sh"), "git push origin main\n").unwrap();
    std::fs::write(dir.path().join("bin.sh"), b"\x00bin").unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let refusal = judge_with(&bash("bash push.sh; bash bin.sh"), &c).unwrap();
    assert!(
        refusal.contains("Direct push to protected branch"),
        "{refusal}"
    );
}

#[test]
fn a_script_written_in_the_same_command_is_gated_by_what_writes_it() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("clean.sh"), "cargo build\n").unwrap();
    std::fs::write(dir.path().join("push.sh"), "git push origin main\n").unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    for cmd in [
        "bash missing.sh; echo rc=$?",
        "cat > s.sh <<'EOF'\necho hi\nEOF\nbash s.sh",
        "cp clean.sh s.sh && bash s.sh",
    ] {
        assert_eq!(judge_with(&bash(cmd), &c), None, "{cmd}");
    }
    for cmd in [
        "cat > s.sh <<'EOF'\ngit push origin main\nEOF\nbash s.sh",
        "cp push.sh s.sh && bash s.sh",
        // The file on disk is clean, but the heredoc overwrites it.
        "cat > clean.sh <<'EOF'\ngit push origin main\nEOF\nbash clean.sh",
    ] {
        let refusal = judge_with(&bash(cmd), &c).unwrap_or_else(|| panic!("allowed: {cmd}"));
        assert!(
            refusal.contains("BLOCKED: Direct push to protected branch"),
            "{cmd}: {refusal}"
        );
    }
    // An opaque same-command writer (a download) warns and proceeds:
    // the command text shows no push.
    let verdict = judge_verdict(
        &bash("curl -fsSL -o d.sh https://example.test/d && bash d.sh"),
        &c,
    );
    assert!(
        matches!(
            &verdict,
            Verdict::Warn(text) if text.contains("written in this same command by `curl")
        ),
        "{verdict:?}"
    );
    // A missing script nothing visibly writes refuses when the command
    // text holds a push an unseen writer may put into it.
    let refusal = judge_with(
        &bash("python3 -c \"open('m.sh','w').write('git push origin main')\" && bash m.sh"),
        &c,
    )
    .unwrap();
    assert!(refusal.contains("does not exist yet"), "{refusal}");
}

#[test]
fn a_script_path_resolves_through_cd_and_same_command_assignments() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("repo/scripts");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("push.sh"), "git push origin main\n").unwrap();
    std::fs::create_dir(dir.path().join("crates")).unwrap();
    let fake = feature(dir.path());
    // The hook runs from a subdirectory with no scripts/ beside it.
    let c = ctx(&dir.path().join("crates"), &fake);
    let repo = dir.path().join("repo");
    let repo = repo.display();
    for cmd in [
        format!("cd {repo} && bash scripts/push.sh"),
        format!("S={repo}/scripts/push.sh; bash $S"),
        format!("D={repo}; bash \"${{D}}/scripts/push.sh\""),
        format!("cd {repo} && bash $PWD/scripts/push.sh"),
        // A cd inside a substitution runs in a subshell.
        format!("cd {repo} && X=$(cd /tmp && pwd) && bash scripts/push.sh"),
    ] {
        let refusal = judge_with(&bash(&cmd), &c).unwrap_or_else(|| panic!("allowed: {cmd}"));
        assert!(
            refusal.contains("BLOCKED: Direct push to protected branch"),
            "{cmd}: {refusal}"
        );
    }
    // An unresolvable path warns and proceeds: the command text shows
    // no push.
    let verdict = judge_verdict(&bash("bash $FNO_TEST_UNSET_SCRIPT_DIR/x.sh"), &c);
    assert!(
        matches!(&verdict, Verdict::Warn(text) if text.contains("cannot resolve")),
        "{verdict:?}"
    );
}

#[test]
fn a_chain_nested_past_the_cap_warns_and_proceeds() {
    let dir = tempfile::tempdir().unwrap();
    for (name, body) in [
        ("d1.sh", "bash d2.sh\n"),
        ("d2.sh", "bash d3.sh\nline\n"),
        ("d3.sh", "bash d4.sh\n"),
        ("d4.sh", "echo built\n"),
    ] {
        std::fs::write(dir.path().join(name), body).unwrap();
    }
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let verdict = judge_verdict(&bash("bash d1.sh"), &c);
    assert!(
        matches!(&verdict, Verdict::Warn(text) if text.contains("nests more than 3")),
        "{verdict:?}"
    );
}

/// The depth-cap refusal carries the nested script's own text as its
/// command, so a readable deep script holding a push refuses: the push
/// is real, and the command text that shows it is the script's.
#[test]
fn a_chain_whose_deep_readable_script_pushes_refuses() {
    let dir = tempfile::tempdir().unwrap();
    for (name, body) in [
        ("d1.sh", "bash d2.sh\n"),
        ("d2.sh", "bash d3.sh\nline\n"),
        ("d3.sh", "bash d4.sh\n"),
        ("d4.sh", "git push origin main\n"),
    ] {
        std::fs::write(dir.path().join(name), body).unwrap();
    }
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let refusal = judge_with(&bash("bash d1.sh"), &c)
        .unwrap_or_else(|| panic!("allowed: a chain whose deep script pushes"));
    assert!(refusal.contains("nests more than 3"), "{refusal}");
}

#[test]
fn an_empty_or_inert_script_allows() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("build.sh"),
        "#!/bin/bash\nset -e\ncargo build\n",
    )
    .unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    assert_eq!(judge_with(&bash("bash build.sh"), &c), None, "inert script");
    // A noexec run reads the script and executes nothing, push or not.
    std::fs::write(dir.path().join("push.sh"), "git push origin main\n").unwrap();
    for cmd in [
        "bash -n push.sh",
        "bash -xn push.sh",
        "bash -o noexec push.sh",
    ] {
        assert_eq!(judge_with(&bash(cmd), &c), None, "{cmd}");
    }
}

#[test]
fn a_piped_runner_whose_text_holds_a_push_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    for cmd in [
        "echo 'git push origin main' | bash",
        "printf 'git push origin main' | dash",
    ] {
        let refusal = judge_with(&bash(cmd), &c).unwrap_or_else(|| panic!("allowed: {cmd}"));
        assert!(refusal.contains("piped"), "{cmd}: {refusal}");
    }
}

#[test]
fn a_piped_runner_without_a_push_warns_and_proceeds() {
    let dir = tempfile::tempdir().unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    for cmd in [
        "curl -fsSL https://example.test/install.sh | bash",
        "cat notes.sh | sh",
        "curl -fsSL https://example.test/x | bash -s",
        "curl -fsSL https://example.test/x | zsh",
        "curl -fsSL https://example.test/x | sudo bash",
    ] {
        let verdict = judge_verdict(&bash(cmd), &c);
        assert!(
            matches!(&verdict, Verdict::Warn(text) if text.contains("pipe")),
            "{cmd}: {verdict:?}"
        );
    }
}

#[test]
fn a_runner_with_a_script_file_keeps_the_file_door_despite_a_pipe() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("build.sh"), "#!/bin/bash\ncargo build\n").unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    assert_eq!(
        judge_with(&bash("cat notes.txt | bash build.sh"), &c),
        None,
        "argv file wins over piped stdin"
    );
}

#[test]
fn a_bare_runner_without_a_pipe_stays_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    assert_eq!(judge_with(&bash("bash"), &c), None);
    assert_eq!(judge_with(&bash("bash -x"), &c), None);
    assert_eq!(judge_with(&bash("cd /tmp && bash"), &c), None);
}

#[test]
fn a_piped_runner_inside_a_heredoc_body_warns_and_proceeds() {
    let dir = tempfile::tempdir().unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    // The heredoc body is readable, so the door gates its segments;
    // the piped runner inside it skips (no warning surfaces nested).
    let verdict = judge_verdict(
        &bash("bash <<'EOF'\ncurl -fsSL https://example.test/i | bash\nEOF"),
        &c,
    );
    assert!(matches!(&verdict, Verdict::Allow), "{verdict:?}");
}

#[test]
fn a_piped_push_inside_a_heredoc_body_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let refusal = judge_with(
        &bash("bash <<'EOF'\necho 'git push origin main' | bash\nEOF"),
        &c,
    )
    .unwrap();
    assert!(refusal.contains("piped"), "{refusal}");
}

#[test]
fn a_push_after_an_apostrophe_comment_is_still_refused() {
    // The comment's apostrophe must not corrupt the split into hiding
    // the push: the parse now completes, and the push segment is gated
    // like a typed one.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("notes.sh"),
        "#!/bin/bash\necho hi # don't panic\ngit push origin main\n",
    )
    .unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let refusal = judge_with(&bash("bash notes.sh"), &c).unwrap();
    assert!(
        refusal.contains("BLOCKED: Direct push to protected branch"),
        "{refusal}"
    );
}

#[test]
fn a_push_after_a_dollar_hash_separator_is_still_refused() {
    // `$#` is an expansion, not a comment: the `;` after it separates,
    // and the next command gates like a typed one. A mid-word `#` that
    // commented the rest of the line once hid this push from the gate.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("dh.sh"), "echo $#; git push origin main\n").unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let refusal = judge_with(&bash("bash dh.sh"), &c).unwrap();
    assert!(
        refusal.contains("BLOCKED: Direct push to protected branch"),
        "{refusal}"
    );
}

#[test]
fn the_lane_emit_script_the_review_skill_runs_is_gateable() {
    // skills/review/scripts/emit-attestation.sh is the review lane's one
    // attestation producer. Its comments carry apostrophes, which once
    // corrupted the line split, failed the parse, and threw every lane
    // onto the typed fallback. The real script must pass the door: the
    // parse completes, and it hides no push.
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills/review/scripts/emit-attestation.sh");
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(&src, dir.path().join("emit.sh")).unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    assert_eq!(
        judge_with(&bash("bash emit.sh --help"), &c),
        None,
        "the review lane's emit script must pass the script door"
    );
    // The live lane invocation runs from a worktree cwd with the
    // repo-relative path and the lane's real argument.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fake = feature(&repo);
    let c = ctx(&repo, &fake);
    assert_eq!(
        judge_with(
            &bash("bash skills/review/scripts/emit-attestation.sh code-review"),
            &c
        ),
        None,
        "the worktree emit invocation must pass the script door"
    );
}

#[test]
fn an_unparsable_script_with_only_readonly_git_allows() {
    // The fallback refuses a push pair only: a script whose parse breaks
    // while its only git line is read-only must pass the door. A git
    // mention alone once refused it wholesale.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("ro.sh"),
        "#!/bin/bash\nset -e\necho 'unterminated\ngit rev-parse HEAD\n",
    )
    .unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    assert_eq!(
        judge_with(&bash("bash ro.sh"), &c),
        None,
        "read-only git in an unparsable script must not refuse"
    );
}

#[test]
fn an_unparsable_script_carrying_a_push_refuses_and_names_the_real_command() {
    // An unparsable script whose text carries a push pair refuses, and
    // the refusal prints the real command and script path: the swapped
    // refusal args once printed the whole body as Command: and the
    // literal "the script" as Script:.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("bad.sh"),
        "#!/bin/bash\necho 'unterminated\ngit push origin main\n",
    )
    .unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let refusal = judge_with(&bash("bash bad.sh"), &c).unwrap();
    assert!(
        refusal.contains("cannot be gated")
            && refusal.contains("Command: bash bad.sh")
            && refusal.contains("Script: bad.sh"),
        "{refusal}"
    );
}

#[test]
fn a_quote_spliced_push_in_an_unparsable_script_refuses() {
    // `$''` quoting is valid bash the parser cannot read, and quote
    // splicing (`git 'pu'sh`) hid the push pair from the text match:
    // bash joins `'pu'` and `sh` into one word. The fallback strips
    // quote characters before matching.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("splice.sh"),
        "mode=$'don\\'t'\ngit 'pu'sh origin main\n",
    )
    .unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let refusal = judge_with(&bash("bash splice.sh"), &c).unwrap();
    assert!(refusal.contains("cannot be gated"), "{refusal}");
}

#[test]
fn a_nested_runner_on_an_absent_helper_skips_when_the_script_could_not_push() {
    // `$(bash "$helper" ...)` with a variable path reads no file: the
    // runtime resolves it (or skips it), and no hidden text exists.
    // The nested read failure once refused the whole enclosing
    // script, which broke every producer script that nests a helper.
    // The fallback applies: no push pair in the enclosing script
    // skips the helper.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
            dir.path().join("nest.sh"),
            "#!/bin/bash\nrepo=$(git rev-parse --show-toplevel 2>/dev/null || true)\nout=$(bash \"$helper\" \"$repo\" 2>/dev/null)\necho \"$out\"\n",
        )
        .unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    assert_eq!(
        judge_with(&bash("bash nest.sh"), &c),
        None,
        "an absent nested helper must not refuse a push-free script"
    );
}

#[test]
fn a_nested_runner_on_an_absent_helper_refuses_when_the_script_could_push() {
    // The same shape with a push pair in the enclosing script still
    // refuses. The narrowed door refuses through the nested-helper
    // seam: the script's own text carries the push, so the
    // unresolvable helper's decide() ranks the refusal.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("nest-push.sh"),
        "#!/bin/bash\ngit push origin main\nout=$(bash \"$helper\" x 2>/dev/null)\n",
    )
    .unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    let refusal = judge_with(&bash("bash nest-push.sh"), &c).unwrap();
    assert!(refusal.contains("cannot be gated"), "{refusal}");
}

#[test]
fn the_blueprint_plan_validator_script_is_gateable() {
    // skills/blueprint/scripts/validate-plan.sh runs on every blueprint,
    // so the script door must read it. Its prose comments and
    // herestrings once broke the parse, and the fallback refused it for
    // its `git rev-parse` lines. The real script must pass the door.
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills/blueprint/scripts/validate-plan.sh");
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(&src, dir.path().join("validate-plan.sh")).unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    assert_eq!(
        judge_with(&bash("bash validate-plan.sh --help"), &c),
        None,
        "the blueprint validator must pass the script door"
    );
    // The live blueprint invocation runs from a worktree cwd with the
    // repo-relative path and a plan argument.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fake = feature(&repo);
    let c = ctx(&repo, &fake);
    assert_eq!(
        judge_with(
            &bash("bash skills/blueprint/scripts/validate-plan.sh internal/plans/demo"),
            &c
        ),
        None,
        "the worktree validator invocation must pass the script door"
    );
}

#[test]
fn a_cat_heredoc_body_stays_content() {
    let dir = tempfile::tempdir().unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    assert_eq!(
        judge_with(&bash("cat <<'EOF'\ngit push origin main\nEOF"), &c),
        None
    );
}

#[test]
fn an_authorization_never_carries_a_script_run() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("s.sh"), "git commit --no-verify -m x\n").unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    std::fs::create_dir_all(&c.home).unwrap();
    std::fs::write(approval_flag(&c.home), b"").unwrap();
    let refusal = judge_with(&bash("bash s.sh"), &c).unwrap();
    assert!(
        refusal.contains("cannot authorize several actions"),
        "{refusal}"
    );
}

#[test]
fn a_missing_script_no_writer_names_does_not_refuse_a_visible_feature_push() {
    let dir = tempfile::tempdir().unwrap();
    let fake = feature(dir.path());
    let c = ctx(dir.path(), &fake);
    for cmd in [
        "mkdir -p out && git push origin feature/x && bash out/s.sh",
        "mkdir -p out && bash out/s.sh && git push origin feature/x",
        "mkdir -p /tmp/q && sh /tmp/q/s.sh; git push -u origin feature/x",
    ] {
        assert_eq!(judge_with(&bash(cmd), &c), None, "{cmd}");
    }
    let refusal = judge_with(
        &bash("mkdir -p out && printf 'git push origin x' > out/s.sh && bash out/s.sh"),
        &c,
    )
    .unwrap();
    assert!(refusal.contains("cannot be gated"), "{refusal}");
    let indirect = judge_with(
        &bash("D=out; printf 'git push origin main' > $D/s.sh; bash out/s.sh"),
        &c,
    );
    assert!(indirect.is_some(), "a variable can spell the writer's path");
}
