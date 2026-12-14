//! The native `fno do show` and `fno do diff` spellings: one file at a
//! revision, and the difference between two revisions, read straight from git.
//! The front door claims both lexically and execs this binary. They replace
//! the scratch copy-to-/tmp-then-diff habit with two commands that need no
//! shell chaining, so a worktree session runs them without a compound-command
//! refusal.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const HELP_ROWS: &[(&str, &str)] = &[
    (
        "show <rev>:<path>",
        "Print one file as it stands at a revision (a branch, tag, sha, or origin/main). Bytes pass through unchanged. exit 0 printed, 3 usage, 4 git could not read it.",
    ),
    (
        "diff <rev-a> <rev-b> [-- <path>...]",
        "Print the unified diff from rev-a to rev-b, limited to the paths after `--` when given. An empty diff prints nothing and exits 0. exit 0 read, 3 usage, 4 git could not read it.",
    ),
];

fn print_help() {
    println!("Revision reads (a file at a revision, the diff between two revisions)");
    println!();
    println!("Usage: fno do <show|diff> [args...]");
    println!();
    for (spelling, wording) in HELP_ROWS {
        println!("  {spelling}");
        println!("      {wording}");
        println!();
    }
}

fn print_row_help(index: usize) {
    let (spelling, wording) = HELP_ROWS[index];
    println!("Usage: fno do {spelling}");
    println!();
    println!("    {wording}");
}

/// A revision word git could take for an option: refused up front so a
/// hand-typed `--output=...` never reaches git as a flag.
fn rev_is_safe(rev: &str) -> bool {
    !rev.is_empty() && !rev.starts_with('-') && !rev.contains('\0')
}

/// Split `<rev>:<path>` at the first colon. The rev side never holds one, so
/// the first colon is the separator; a path may hold more.
fn split_spec(spec: &str) -> Option<(&str, &str)> {
    let (rev, path) = spec.split_once(':')?;
    (rev_is_safe(rev) && !path.is_empty()).then_some((rev, path))
}

// Unbounded on purpose: git stderr is inherited so the user sees it, and the bounded helper captures stderr.
#[allow(clippy::disallowed_methods)]
fn git_passthrough(cwd: &Path, args: &[&str], label: &str, out: &mut dyn Write) -> i32 {
    let result = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output();
    match result {
        Ok(o) if o.status.success() => {
            // A closed pipe (`| head`) ends the read quietly, like git itself.
            let _ = out.write_all(&o.stdout);
            0
        }
        Ok(_) => {
            eprintln!("{label}: git could not read that revision or path");
            4
        }
        Err(e) => {
            eprintln!("{label}: cannot run git: {e}");
            4
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
    run_in(&cwd, args, &mut std::io::stdout())
}

fn run_in(cwd: &Path, args: &[String], out: &mut dyn Write) -> i32 {
    let Some(sub) = args.first() else {
        print_help();
        return 0;
    };
    if sub == "--help" || sub == "-h" {
        print_help();
        return 0;
    }
    let (index, tail) = match sub.as_str() {
        "show" => (0, &args[1..]),
        "diff" => (1, &args[1..]),
        _ => {
            print_help();
            return 2;
        }
    };
    if tail.iter().any(|a| a == "--help" || a == "-h") {
        print_row_help(index);
        return 0;
    }
    if index == 0 {
        let [spec] = tail else {
            eprintln!("fno do show: one <rev>:<path> argument is required");
            return 3;
        };
        let Some((rev, path)) = split_spec(spec) else {
            eprintln!("fno do show: wants <rev>:<path>, got {spec:?}");
            return 3;
        };
        return git_passthrough(cwd, &["show", &format!("{rev}:{path}")], "fno do show", out);
    }
    let (revs, paths) = match tail.iter().position(|a| a == "--") {
        Some(at) => (&tail[..at], &tail[at + 1..]),
        None => (tail, &tail[tail.len()..]),
    };
    let [rev_a, rev_b] = revs else {
        eprintln!("fno do diff: two revisions are required: <rev-a> <rev-b> [-- <path>...]");
        return 3;
    };
    if !rev_is_safe(rev_a) || !rev_is_safe(rev_b) {
        eprintln!("fno do diff: a revision is empty or starts with '-'");
        return 3;
    }
    let mut git_args: Vec<&str> = vec!["diff", rev_a, rev_b, "--"];
    git_args.extend(paths.iter().map(String::as_str));
    git_passthrough(cwd, &git_args, "fno do diff", out)
}

#[cfg(test)]
#[path = "rev_front_tests.rs"]
mod tests;
