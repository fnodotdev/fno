use super::*;
use regex::Regex;

/// the + form the node shipped shows in the one line a user reads, and
/// the line matches the parser: `normalize` takes one positional (the
/// prompt) and refuses a second, so the name rides `--name`.
#[test]
fn the_spawn_usage_line_names_the_plus_form() {
    let line = command_usage("spawn").expect("spawn has a usage line");
    assert!(
        line.starts_with("spawn [prompt] [--name <name>]"),
        "the one positional is the prompt; the name rides --name: {line}"
    );
    assert!(
        line.contains("+flag=<value>"),
        "the usage line names the + form: {line}"
    );
    assert!(
        line.contains("nothing folds after the fence"),
        "the usage line states the byte-exact payload rule: {line}"
    );
}

/// every flag loop-check's parser accepts appears in its help
/// body. This is the gate that retires the class: --driver was
/// load-bearing, accepted, and absent from the one place a user can
/// look, and nothing caught that. The gate reads parse_args's own
/// source, so a new flag cannot land undocumented.
#[test]
fn loop_check_help_covers_every_accepted_flag() {
    let source = include_str!("../gate/loopcheck/args.rs");
    let start = source
        .find("fn parse_args(")
        .expect("parse_args not found in loopcheck/args.rs");
    let body = &source[start..];
    let body = &body[..body.find("\n}\n").expect("parse_args has no closing brace")];

    let flag = Regex::new(r#"try_flag_value\(arg, "(--[\w-]+)"|arg == "(--[\w-]+)""#).unwrap();
    let mut flags: Vec<&str> = Vec::new();
    for caps in flag.captures_iter(body) {
        let f = caps
            .get(1)
            .or_else(|| caps.get(2))
            .expect("one alternation matched")
            .as_str();
        if !flags.contains(&f) {
            flags.push(f);
        }
    }
    // Positive control: the extraction must find the known flags, so a
    // broken scan fails loudly instead of passing on an empty set.
    assert!(
        flags.contains(&"--state"),
        "scan missed --state; extraction is broken: {flags:?}"
    );
    assert!(
        flags.contains(&"--driver"),
        "scan missed --driver; extraction is broken: {flags:?}"
    );
    assert!(
        flags.len() >= 16,
        "unexpectedly few flags scanned: {flags:?}"
    );

    for f in &flags {
        assert!(
            LOOP_CHECK_USAGE.contains(f),
            "loop-check accepts {f} but LOOP_CHECK_USAGE never names it"
        );
    }
    // The contract words the node asked for, beyond the flag spellings.
    // Whitespace-normalized: the const line-wraps its prose.
    let one_line: String = LOOP_CHECK_USAGE
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(command_help("loop-check").is_some());
    assert!(one_line.contains("target (the default)"));
    assert!(one_line.contains("target manifest"));
    assert!(one_line.contains("lead manifest"));
}
