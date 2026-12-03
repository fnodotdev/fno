use super::*;

fn segs(command: &str) -> Vec<String> {
    command_segments(command)
        .expect("balanced")
        .iter()
        .map(|s| s.join(" "))
        .collect()
}

#[test]
fn segments_split_at_separators_keywords_and_lines() {
    assert_eq!(
        segs("cd /tmp && git push origin main"),
        ["cd /tmp", "git push origin main"]
    );
    assert_eq!(
        segs("true |& git push origin main"),
        ["true", "git push origin main"]
    );
    assert_eq!(
        segs("if git push origin main; then true; fi"),
        ["git push origin main", "true"]
    );
    assert_eq!(
        segs("git status\ngh pr merge 1"),
        ["git status", "gh pr merge 1"]
    );
    assert_eq!(segs("git push \\\norigin main"), ["git push origin main"]);
    // The lexer glues `);` into one token; it still separates.
    assert!(segs("X=$(pwd); git push origin main")
        .iter()
        .any(|s| s == "git push origin main"));
    assert_eq!(
        segs("git push origin feat # main"),
        ["git push origin feat"]
    );
}

#[test]
fn quoted_text_and_heredoc_bodies_are_not_command_positions() {
    assert_eq!(
        segs("fno backlog idea \"x && gh pr merge 1\""),
        ["fno backlog idea x && gh pr merge 1"]
    );
    assert_eq!(segs("git commit -m \"a\nb\""), ["git commit -m a\nb"]);
    assert_eq!(
        segs("cat <<'EOF'\ngit push origin main\nEOF"),
        ["cat << EOF"]
    );
    // An unterminated body fails closed: its lines are commands again.
    assert!(segs("cat <<EOF\ngit push origin main").contains(&"git push origin main".to_string()));
    assert!(segs("echo \"$(\ngh pr merge 1)\"").contains(&"gh pr merge 1".to_string()));
}

#[test]
fn an_unbalanced_quote_is_err() {
    assert!(command_segments("git commit -m 'oops").is_err());
}

#[test]
fn effective_argv_strips_wrappers_runners_and_assignments() {
    let argv = |s: &str| effective_argv_and_assignments(&split_words(s).unwrap());
    assert_eq!(argv("sudo -u x git push").0, ["git", "push"]);
    assert_eq!(
        argv("env --unset GH_REPO gh pr merge 1").0,
        ["gh", "pr", "merge", "1"]
    );
    assert_eq!(
        argv("timeout 10 GH_TOKEN=t gh pr merge 1").0,
        ["gh", "pr", "merge", "1"]
    );
    assert_eq!(
        argv("bash -lc \"git push origin main\"").0,
        ["git", "push", "origin", "main"]
    );
    assert_eq!(
        argv("bash -o pipefail -c \"git push origin main\"").0,
        ["git", "push", "origin", "main"]
    );
    assert_eq!(
        argv("X=1 eval 'gh pr create'"),
        (
            vec!["gh".into(), "pr".into(), "create".into()],
            vec!["X=1".into()]
        )
    );
}

#[test]
fn hooks_path_reads_are_not_settings() {
    let words = |s: &str| command_segments(s).unwrap().remove(0);
    assert!(sets_hooks_path(&words(
        "git -c core.hooksPath=/dev/null push"
    )));
    assert!(sets_hooks_path(&words("git config core.hooksPath /tmp/h")));
    assert!(!sets_hooks_path(&words("git config core.hooksPath 2>&1")));
    assert!(!sets_hooks_path(&words("git config --get core.hooksPath")));
    assert!(!sets_hooks_path(&words("git commit -m core.hooksPath")));
    assert_eq!(
        strip_git_global_opts(&words("git -C /r --no-pager push o m")),
        ["git", "push", "o", "m"]
    );
}

#[test]
fn redirects_and_heredocs_that_can_carry_a_second_action() {
    let toks = |s: &str| split_words(s).unwrap();
    assert!(!writes_a_file(&toks("git commit -m ok 2 >& 1")));
    assert!(writes_a_file(&toks("git commit -m ok > /tmp/log")));
    assert!(has_unquoted_heredoc("git commit -F - <<EOF\nmsg\nEOF"));
    assert!(!has_unquoted_heredoc(
        "git commit -F - <<'EOF'\nfix <<EOF parsing\nEOF"
    ));
    assert!(!has_unquoted_heredoc("git commit -m \"shift << 2\""));
}

#[test]
fn a_runner_c_string_with_a_dollar_zero_name_still_retokenizes() {
    let argv = |s: &str| effective_argv_and_assignments(&split_words(s).unwrap()).0;
    assert_eq!(
        argv("bash -c 'git push origin main' sh"),
        ["git", "push", "origin", "main"]
    );
    assert_eq!(
        argv("sh -c 'git push origin main' x"),
        ["git", "push", "origin", "main"]
    );
}

#[test]
fn pipe_fed_texts_name_segments_after_a_pipe() {
    assert_eq!(pipe_fed_texts("curl x | bash"), ["bash".to_string()]);
    assert_eq!(
        pipe_fed_texts("a | b | bash"),
        ["b".to_string(), "bash".to_string()]
    );
    assert_eq!(pipe_fed_texts("true |& bash"), ["bash".to_string()]);
    assert_eq!(
        pipe_fed_texts("if true; then cat f | bash; fi"),
        ["bash".to_string()]
    );
    // A `;` ends a pipeline: the next stage reads the tool's stdin.
    assert_eq!(pipe_fed_texts("a; bash"), Vec::<String>::new());
    // A terminated heredoc body is content at this level.
    assert_eq!(
        pipe_fed_texts("bash <<'EOF'\ncurl x | bash\nEOF"),
        Vec::<String>::new()
    );
    // A substitution body is command position at its own level.
    assert_eq!(
        pipe_fed_texts("echo \"$(cat f | bash)\""),
        ["bash".to_string()]
    );
}

#[test]
fn heredoc_bodies_collect_each_body_up_to_its_terminator() {
    assert_eq!(
        heredoc_bodies("cat <<'EOF'\ngit push origin main\nEOF"),
        ["git push origin main"]
    );
    assert_eq!(
        heredoc_bodies("bash <<EOF\nset -x\nfoo\nEOF\ntrue <<'T'\nbar\nT"),
        ["set -x\nfoo", "bar"]
    );
    assert_eq!(heredoc_bodies("cat <<'EOF'\nonly line"), ["only line"]);
    assert!(heredoc_bodies("echo hi").is_empty());
}

#[test]
fn an_apostrophe_in_a_trailing_comment_does_not_swallow_lines() {
    // Comments are inert to the split and to the substitution walk: an
    // apostrophe inside one must not corrupt the line split, and a
    // `$(...)` named in a comment is not command position. The lexer
    // drops the text, so quote state inside a comment must not leak
    // past the newline either: `# don't` once opened a phantom single
    // quote, the split merged the following lines into it, and any
    // script with such a comment failed to parse.
    let lines = split_lines_outside_quotes("echo hi # don't panic\ngit status\n");
    assert_eq!(lines, ["echo hi # don't panic", "git status", ""]);
    assert_eq!(
        segs("echo hi # see $(git push origin main) docs"),
        ["echo hi"]
    );
}

#[test]
fn an_escaped_hash_is_no_comment_and_its_substitution_still_gates() {
    // `\#` is an escaped word char, not a comment: the substitution
    // after it executes in bash and must stay in command position.
    assert!(
        segs(r"\# $(git push origin main)")
            .iter()
            .any(|s| s == "git push origin main"),
        "the escaped hash must not eat the substitution body"
    );
}

#[test]
fn a_midword_hash_is_word_text_across_the_walkers() {
    // bash comments start at a word-start `#`. Mid-word text is one
    // word, `$#` is an expansion whose `;` still separates the next
    // command, and a heredoc after it opens like any other.
    assert_eq!(segs("echo a#b"), ["echo a#b"]);
    assert_eq!(
        segs("echo $#; git push origin main"),
        ["echo $#", "git push origin main"]
    );
    assert_eq!(
        segs("$# x <<EOF\ngit push origin main\nEOF"),
        ["$# x << EOF"]
    );
}
