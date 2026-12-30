use super::*;

fn row(spec: &str, desc: &str) -> (String, String) {
    (spec.to_string(), desc.to_string())
}

/// Three wire shapes: commander (claude) wraps descriptions far right and
/// drops a long flag's description to the next line; clap (codex) puts
/// every description on following lines with blank lines between; v2
/// opencode uses capital headers and one line per entry. A `Usage:` line
/// mentioning `[options]` must not open a flag section.
#[test]
fn parses_commander_clap_and_opencode_help() {
    let commander = "Usage: claude [options] [command]\n\nOptions:\n  --add-dir <dirs...>   Extra dirs\n                        to allow\n  --allowedTools <tools...>\n      Tools to allow\n  -h, --help            Display help\n\nCommands:\n  attach <id>           Open a session\n";
    let s = parse_help(commander);
    assert_eq!(s.len(), 2);
    assert_eq!(s[0].kind, SectionKind::Flags);
    assert_eq!(
        s[0].entries,
        vec![
            row("--add-dir <dirs...>", "Extra dirs to allow"),
            row("--allowedTools <tools...>", "Tools to allow"),
            row("-h, --help", "Display help"),
        ]
    );
    assert_eq!(s[1].entries, vec![row("attach <id>", "Open a session")]);

    let clap = "Usage: codex [OPTIONS]\n\nOptions:\n  -c, --config <key=value>\n          Override a value.\n\n          Examples: one\n\n      --oss\n          Use open-source provider\n\n  -a, --ask-for-approval <POLICY>\n          Possible values:\n          - never: Never ask\n";
    let s = parse_help(clap);
    assert_eq!(
        s[0].entries,
        vec![
            row(
                "-c, --config <key=value>",
                "Override a value. Examples: one"
            ),
            row("--oss", "Use open-source provider"),
            row(
                "-a, --ask-for-approval <POLICY>",
                "Possible values: - never: Never ask"
            ),
        ]
    );

    let opencode = "USAGE\n  opencode run [flags]\n\nFLAGS\n  --title string    Session title\n\nGLOBAL FLAGS\n  --help, -h        Show help\n\nSUBCOMMANDS\n  run               Run OpenCode\n";
    let s = parse_help(opencode);
    let titles: Vec<&str> = s.iter().map(|x| x.title.as_str()).collect();
    assert_eq!(titles, ["FLAGS", "GLOBAL FLAGS", "SUBCOMMANDS"]);
    assert_eq!(s[0].entries, vec![row("--title string", "Session title")]);

    // muse groups flags under headers that name no kind.
    let muse = "Options:\n      --oss\n          Local\n\nSafety (on by default):\n      --yolo\n          No sandbox\n\nExamples:\n  muse --yolo\n";
    let s = parse_help(muse);
    let titles: Vec<&str> = s.iter().map(|x| x.title.as_str()).collect();
    assert_eq!(titles, ["Options", "Safety (on by default)"]);
    let safety = s.last().map(|x| x.entries.clone());
    assert_eq!(safety, Some(vec![row("--yolo", "No sandbox")]));
}

/// A snapshot that lost its header names the file and the line it wants;
/// a good one renders its version and an escaped, dash-mapped cell.
#[test]
fn snapshot_header_is_required_and_cells_are_escaped() {
    let err = parse_snapshot("claude.txt", "Usage: claude\n").unwrap_err();
    assert!(
        err.contains("claude.txt") && err.contains("line 1"),
        "{err}"
    );
    let snap = parse_snapshot(
            "claude.txt",
            "$ claude --help\nversion: 2.1.296 (Claude Code)\n\nOptions:\n  --cloud [a|b]   Off \u{2014} on\n",
        )
        .unwrap();
    let page = render_page("claude", "# Launch claude\n", &[snap]);
    assert!(
        page.contains("Captured from `2.1.296 (Claude Code)`."),
        "{page}"
    );
    assert!(page.contains("| `--cloud [a\\|b]` | Off - on |"), "{page}");
}
