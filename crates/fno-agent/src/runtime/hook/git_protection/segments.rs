//! Command position. Gate keywords (`git`, `gh pr merge`) fire only at the
//! start of a command or right after a shell separator, never inside a
//! quoted argument. Lines split outside quotes first, heredoc bodies are
//! content, and `$( ... )` bodies are re-segmented.

use super::super::bg_process_guard::{shlex_lex, starts_a_comment, Lex};
use regex::Regex;
use std::sync::OnceLock;

pub(super) type Segment = Vec<String>;

/// An open quote or a trailing escape: command position is unknowable, so
/// the caller takes the deny-leaning whole-string path.
#[derive(Debug)]
pub(super) struct Unbalanced;

const SEPARATORS: &[&str] = &[";", ";;", "&&", "||", "|", "|&", "&", ")"];

/// A separator token, including the lexer's glued punctuation runs: `);`
/// in `X=$(pwd); git push` is one token, and reading it as a word kept the
/// push off command position.
fn is_separator(tok: &str) -> bool {
    SEPARATORS.contains(&tok)
        || (tok.chars().all(|c| ";&|()".contains(c)) && tok.chars().any(|c| ";&|)".contains(c)))
}

/// True when the token is a command wrapper (`sudo`, `env`, `xargs`, ...):
/// a wrapper can move or relocate the command it runs, so the folder the
/// bare argv names is not certain.
pub(super) fn is_a_wrapper(tok: &str) -> bool {
    CMD_WRAPPERS.contains(&base_lower(tok).as_str())
}

/// True when the command carries a separator that breaks a leading `cd`'s
/// reach: a pipe (`|`, `|&`), or an async `&`. `&&` and `;` carry the
/// folder to the next command. A command the lexer cannot split vetoes.
pub(super) fn cd_breaking_separator(command: &str) -> bool {
    let Some(tokens) = shlex_lex(
        command,
        Lex {
            punct: true,
            comments: true,
        },
    ) else {
        return true;
    };
    tokens
        .iter()
        .any(|tok| is_separator(tok) && (tok.contains('|') || has_unpaired_amp(tok)))
}

/// True when a run of `&` inside the token holds an odd member: the async
/// `&`, or a glued run like `&&&`. A paired `&&` carries the cd.
fn has_unpaired_amp(tok: &str) -> bool {
    let mut run = 0usize;
    for c in tok.chars() {
        if c == '&' {
            run += 1;
        } else {
            if run % 2 == 1 {
                return true;
            }
            run = 0;
        }
    }
    run % 2 == 1
}
// Keywords occupy command position, so the real command is the next token:
// `! git push origin main` and `if git push ...; then` hide nothing.
const KEYWORDS: &[&str] = &[
    "then", "do", "if", "elif", "else", "while", "until", "!", "{", "}", "fi", "done", "esac",
    "case", "in", "select", "for",
];
const CMD_WRAPPERS: &[&str] = &[
    "sudo", "env", "command", "time", "nice", "builtin", "exec", "xargs", "nohup", "stdbuf",
    "eval", "coproc", "timeout", "gtimeout", "setsid", "doas",
];
pub(super) const SHELL_RUNNERS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh"];
const WRAPPER_VALUE_OPTS: &[&str] = &[
    "-u",
    "-g",
    "-n",
    "-C",
    "-s",
    "-k",
    "-p",
    "--user",
    "--unset",
    "--group",
    "--chdir",
    "--signal",
    "--kill-after",
];
const GIT_GLOBAL_VALUE_OPTS: &[&str] = &[
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--exec-path",
    "--super-prefix",
];
const GIT_GLOBAL_FLAGS: &[&str] = &[
    "-p",
    "--paginate",
    "--no-pager",
    "--bare",
    "--no-replace-objects",
    "--literal-pathspecs",
    "--glob-pathspecs",
    "--noglob-pathspecs",
    "--icase-pathspecs",
    "--no-optional-locks",
];
const GIT_CONFIG_READ_FLAGS: &[&str] = &[
    "--get",
    "--get-all",
    "--get-regexp",
    "--list",
    "-l",
    "--show-origin",
    "--unset",
    "--unset-all",
];
/// Output redirection as whole operator tokens. `<` is absent on purpose:
/// input redirection runs nothing, and `<<` is the recommended escape.
pub(super) const REDIRECT_TOKENS: &[&str] = &[">", ">>", ">|", ">&", "&>", "&>>"];

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("static regex"))
}

fn assign_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^[A-Za-z_][A-Za-z0-9_]*=")
}

fn duration_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^\d+(\.\d+)?[smhd]?$")
}

/// The executable's basename, lowercased: `/usr/bin/GH` reads as `gh`.
pub(super) fn base_lower(tok: &str) -> String {
    tok.rsplit('/').next().unwrap_or(tok).to_lowercase()
}

/// `str.isdigit` on ASCII input: non-empty and every char a digit.
pub(super) fn is_digits(tok: &str) -> bool {
    !tok.is_empty() && tok.chars().all(|c| c.is_ascii_digit())
}

/// `shlex.split`: posix words, operators kept inside words, no comments.
pub(super) fn split_words(text: &str) -> Option<Vec<String>> {
    shlex_lex(
        text,
        Lex {
            punct: false,
            comments: false,
        },
    )
}

/// The first heredoc opener on `line` outside quotes and comments, as
/// `(delimiter, is_dash)`. `<<<` and a `<<` with no word after are not
/// openers, so the line keeps no body exemption.
pub(super) fn find_heredoc_opener(line: &str) -> Option<(String, bool)> {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut quote: Option<char> = None;
    while i < n {
        let ch = chars[i];
        if let Some(q) = quote {
            if ch == '\\' && q == '"' && i + 1 < n {
                i += 2;
                continue;
            }
            if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            i += 1;
            continue;
        }
        if ch == '\\' && i + 1 < n {
            i += 2;
            continue;
        }
        if ch == '#' && starts_a_comment(i.checked_sub(1).and_then(|p| chars.get(p)).copied()) {
            break;
        }
        if ch == '<' && i + 1 < n && chars[i + 1] == '<' {
            if let Some(opener) = parse_heredoc_at(&chars, i + 2) {
                return Some(opener);
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    None
}

fn parse_heredoc_at(chars: &[char], mut j: usize) -> Option<(String, bool)> {
    let n = chars.len();
    let mut dash = false;
    if j < n && chars[j] == '-' {
        dash = true;
        j += 1;
    }
    if j < n && (chars[j] == '\'' || chars[j] == '"') {
        j += 1;
    }
    let first = *chars.get(j)?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    let word: String = chars[j..]
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || **c == '_' || **c == '-')
        .collect();
    Some((word, dash))
}

fn heredoc_ends(line: &str, delim: &str, dash: bool) -> bool {
    let term = if dash {
        line.trim_start_matches('\t')
    } else {
        line
    };
    term == delim
}

/// Split on newlines outside quotes. A newline inside a quote is one
/// argument (a commit body, a mail text); inside a heredoc body quoting does
/// not apply, so an apostrophe in prose cannot swallow the terminator. A
/// comment is quote-inert to its newline, matching the lexer's comment drop.
pub(super) fn split_lines_outside_quotes(command: &str) -> Vec<String> {
    let chars: Vec<char> = command.chars().collect();
    let n = chars.len();
    let mut lines = Vec::new();
    let mut buf = String::new();
    let mut quote: Option<char> = None;
    let mut heredoc: Option<(String, bool)> = None;
    let mut i = 0;
    while i < n {
        let ch = chars[i];
        if let Some((delim, dash)) = &heredoc {
            if ch == '\n' {
                let line = std::mem::take(&mut buf);
                let done = heredoc_ends(&line, delim, *dash);
                lines.push(line);
                if done {
                    heredoc = None;
                }
            } else {
                buf.push(ch);
            }
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' && q == '"' && i + 1 < n {
                buf.push(ch);
                buf.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if ch == q {
                quote = None;
            }
            buf.push(ch);
            i += 1;
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            buf.push(ch);
            i += 1;
            continue;
        }
        if ch == '\\' && i + 1 < n {
            buf.push(ch);
            buf.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if ch == '#' && starts_a_comment(i.checked_sub(1).and_then(|p| chars.get(p)).copied()) {
            // A comment runs to the newline and quotes inside it are
            // inert. The lexer drops the text, so tracking its quotes here
            // would desync the split from the parse: an apostrophe in a
            // trailing comment once swallowed the following lines and
            // failed every parse of the script carrying it.
            buf.push(ch);
            i += 1;
            while let Some(&c) = chars.get(i) {
                if c == '\n' {
                    break;
                }
                buf.push(c);
                i += 1;
            }
            continue;
        }
        if ch == '\n' {
            let line = std::mem::take(&mut buf);
            heredoc = find_heredoc_opener(&line);
            lines.push(line);
            i += 1;
            continue;
        }
        buf.push(ch);
        i += 1;
    }
    lines.push(buf);
    lines
}

/// The body of each `$( ... )` the shell executes on `line`, double quotes
/// included. Single quotes expand nothing, and backticks are left alone:
/// markdown code spans in prose use them. A comment executes nothing, and
/// an escaped char opens no substitution.
fn substitution_bodies(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut out = Vec::new();
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < n {
        let ch = chars[i];
        if quote == Some('\'') {
            if ch == '\'' {
                quote = None;
            }
            i += 1;
            continue;
        }
        if quote == Some('"') && ch == '\\' && i + 1 < n {
            i += 2;
            continue;
        }
        if quote.is_none() {
            if ch == '\\' && i + 1 < n && chars.get(i + 1).copied() != Some('\n') {
                // An escaped char is word text: `\#` is no comment, and
                // `\$(` opens no substitution.
                i += 2;
                continue;
            }
            if ch == '#' && starts_a_comment(i.checked_sub(1).and_then(|p| chars.get(p)).copied()) {
                // A comment executes nothing, so its `$(...)` text is not
                // command position.
                break;
            }
        }
        if ch == '$' && i + 1 < n && chars[i + 1] == '(' {
            let mut depth = 1i32;
            let mut j = i + 2;
            while j < n && depth != 0 {
                depth += i32::from(chars[j] == '(') - i32::from(chars[j] == ')');
                j += 1;
            }
            if depth == 0 {
                out.push(chars[i + 2..j - 1].iter().collect());
                i = j;
                continue;
            }
        }
        if quote.is_none() && (ch == '\'' || ch == '"') {
            quote = Some(ch);
        } else if Some(ch) == quote {
            quote = None;
        }
        i += 1;
    }
    out
}

/// Every command-position segment of `command`. A backslash-newline joins
/// lines first, so `git push \<nl>origin main` is one push. An unterminated
/// heredoc fails closed: every line is judged as a command again.
pub(super) fn command_segments(command: &str) -> Result<Vec<Segment>, Unbalanced> {
    command_segments_at(command, 0)
}

/// The segments of `command` without the `$( ... )` bodies, which run in a
/// subshell: a `cd` or assignment there never reaches the next command.
pub(super) fn top_level_segments(command: &str) -> Vec<Segment> {
    let mut text = command.to_string();
    for body in substitution_bodies(command) {
        text = text.replace(&format!("$({body})"), "SUBST");
    }
    command_segments_at(&text, 3).unwrap_or_default()
}

fn command_segments_at(command: &str, depth: usize) -> Result<Vec<Segment>, Unbalanced> {
    static CONT: OnceLock<Regex> = OnceLock::new();
    let command = re(&CONT, r"\\\r?\n").replace_all(command, "");
    let lines = split_lines_outside_quotes(&command);
    let mut segments = Vec::new();
    let mut heredoc: Option<(String, bool)> = None;
    for line in &lines {
        if let Some((delim, dash)) = &heredoc {
            if heredoc_ends(line, delim, *dash) {
                heredoc = None;
            }
            continue;
        }
        if !line.trim().is_empty() {
            segments.extend(segments_one_line(line)?);
            if depth < 3 {
                for body in substitution_bodies(line) {
                    segments.extend(command_segments_at(&body, depth + 1)?);
                }
            }
        }
        if let Some(opener) = find_heredoc_opener(line) {
            heredoc = Some(opener);
        }
    }
    if heredoc.is_some() {
        segments.clear();
        for line in &lines {
            if !line.trim().is_empty() {
                segments.extend(segments_one_line(line)?);
            }
        }
    }
    Ok(segments)
}

fn segments_one_line(line: &str) -> Result<Vec<Segment>, Unbalanced> {
    let tokens = shlex_lex(
        line,
        Lex {
            punct: true,
            comments: true,
        },
    )
    .ok_or(Unbalanced)?;
    let mut segments = Vec::new();
    let mut current: Segment = Vec::new();
    let mut at_start = true;
    for tok in tokens {
        if is_separator(&tok) {
            if !current.is_empty() {
                segments.push(std::mem::take(&mut current));
            }
            at_start = true;
            continue;
        }
        if at_start && KEYWORDS.contains(&tok.as_str()) {
            continue;
        }
        current.push(tok);
        at_start = false;
    }
    if !current.is_empty() {
        segments.push(current);
    }
    Ok(segments)
}

pub(super) fn is_dash_c(tok: &str) -> bool {
    tok.starts_with('-') && !tok.starts_with("--") && tok[1..].contains('c')
}

/// A shell runner option token, counted as the tokens it spans. `-o name`,
/// `-O shopt` and their `+` forms take the next token as a value, also
/// inside a cluster (`-euo pipefail`); so do `--rcfile` and `--init-file`.
/// A bare `-` (read the script from stdin) spans one token. None when `tok`
/// is not an option. Read as a bare flag, an option value would pass for
/// the script path.
pub(super) fn runner_option_width(tok: &str) -> Option<usize> {
    if tok == "--rcfile" || tok == "--init-file" {
        return Some(2);
    }
    if tok == "-" || tok.starts_with("--") {
        return Some(1);
    }
    let flags = tok.strip_prefix('-').or_else(|| tok.strip_prefix('+'))?;
    if flags.is_empty() {
        return None;
    }
    Some(1 + flags.chars().filter(|c| matches!(c, 'o' | 'O')).count())
}

pub(super) fn effective_argv(seg: &[String]) -> Vec<String> {
    effective_argv_and_assignments(seg).0
}

/// The real argv plus the `NAME=value` assignments a shell applies. Strips
/// subshell `(`, assignments, wrappers with their own options, and a shell
/// runner's `-c`. A wrapper whose one argument holds a whole command
/// (`eval "git push origin main"`) is re-tokenized so the command surfaces.
pub(super) fn effective_argv_and_assignments(seg: &[String]) -> (Vec<String>, Vec<String>) {
    let n = seg.len();
    let mut i = 0;
    let mut saw_wrapper = false;
    let mut assignments = Vec::new();
    while i < n {
        let tok = &seg[i];
        if tok == "(" || assign_re().is_match(tok) {
            if tok != "(" {
                assignments.push(tok.clone());
            }
            i += 1;
            continue;
        }
        let base = base_lower(tok);
        if CMD_WRAPPERS.contains(&base.as_str()) {
            i += 1;
            saw_wrapper = true;
            continue;
        }
        if SHELL_RUNNERS.contains(&base.as_str()) {
            let mut j = i + 1;
            while let Some(tok) = seg.get(j).filter(|t| !is_dash_c(t)) {
                let Some(width) = runner_option_width(tok) else {
                    break;
                };
                j += width;
            }
            if j < n && is_dash_c(&seg[j]) && j + 1 < n {
                i = j + 1;
                continue;
            }
        }
        if saw_wrapper && WRAPPER_VALUE_OPTS.contains(&tok.as_str()) && i + 1 < n {
            i += 2;
            continue;
        }
        if saw_wrapper && (tok.starts_with('-') || duration_re().is_match(tok)) {
            i += 1;
            continue;
        }
        break;
    }
    let argv: Vec<String> = seg[i..].to_vec();
    if argv
        .first()
        .is_some_and(|a| a.chars().any(char::is_whitespace))
    {
        // A runner's `-c` string re-tokenizes; trailing words are the POSIX
        // `$0` and positional args of that string, not part of the command.
        let inner = split_words(&argv[0])
            .unwrap_or_else(|| argv[0].split_whitespace().map(str::to_string).collect());
        if !inner.is_empty() {
            let (inner_argv, inner_assignments) = effective_argv_and_assignments(&inner);
            assignments.extend(inner_assignments);
            return (inner_argv, assignments);
        }
    }
    (argv, assignments)
}

/// Drop git's global options so argv[1] is the subcommand:
/// `git -C /repo push origin main` reads as `git push origin main`.
pub(super) fn strip_git_global_opts(argv: &[String]) -> Vec<String> {
    let rest = &argv[argv.len().min(1)..];
    let mut i = 0;
    while i < rest.len() {
        let tok = rest[i].as_str();
        if GIT_GLOBAL_VALUE_OPTS.contains(&tok) {
            i += 2;
            continue;
        }
        let attached = tok.starts_with("--")
            && tok
                .split_once('=')
                .is_some_and(|(k, _)| GIT_GLOBAL_VALUE_OPTS.contains(&k));
        if GIT_GLOBAL_FLAGS.contains(&tok) || attached {
            i += 1;
            continue;
        }
        break;
    }
    let mut out: Vec<String> = argv.iter().take(1).cloned().collect();
    out.extend(rest.iter().skip(i).cloned());
    out
}

fn has_config_value(rest: &[String]) -> bool {
    let mut skip = false;
    for (i, tok) in rest.iter().enumerate() {
        if skip {
            skip = false;
        } else if REDIRECT_TOKENS.contains(&tok.as_str())
            || matches!(tok.as_str(), "<" | "<<" | "<<<" | "<&")
        {
            skip = true;
        } else if is_digits(tok)
            && rest
                .get(i + 1)
                .is_some_and(|next| REDIRECT_TOKENS.contains(&next.as_str()))
        {
            continue;
        } else if !tok.starts_with('-') {
            return true;
        }
    }
    false
}

/// True when this git call points core.hooksPath elsewhere. That disables
/// .git/hooks/pre-push, the protected-branch guard, so it is a
/// --no-verify by another name. Positional, so a commit message naming
/// the key is not a setting.
pub(super) fn sets_hooks_path(argv: &[String]) -> bool {
    for (idx, tok) in argv.iter().enumerate() {
        let low = tok.to_lowercase();
        if low.starts_with("core.hookspath=") {
            return true;
        }
        if low == "core.hookspath" {
            let before: Vec<String> = argv[..idx].iter().map(|a| a.to_lowercase()).collect();
            if before.last().map(String::as_str) == Some("-c") {
                return true;
            }
            if before.iter().skip(1).any(|a| a == "config") {
                if before
                    .iter()
                    .any(|a| GIT_CONFIG_READ_FLAGS.contains(&a.as_str()))
                {
                    continue;
                }
                if has_config_value(&argv[idx + 1..]) {
                    return true;
                }
            }
        }
    }
    false
}

/// True when a redirection writes a file. `2>&1` and `>&2` duplicate a
/// descriptor and write nothing.
pub(super) fn writes_a_file(tokens: &[String]) -> bool {
    for (idx, tok) in tokens.iter().enumerate() {
        if !REDIRECT_TOKENS.contains(&tok.as_str()) {
            continue;
        }
        if tok == ">&" || tok == "&>" {
            let next = tokens.get(idx + 1).map(String::as_str).unwrap_or("");
            if is_digits(next) || is_digits(next.trim_end_matches('-')) {
                continue;
            }
        }
        return true;
    }
    false
}

/// The body text of every heredoc in `command`: each opener's lines up to
/// its terminator, joined with newlines. Quoting of the delimiter does not
/// matter here: a body fed to a shell runner executes either way, so the
/// script door gates quoted bodies too (`bash <<'EOF'`).
pub(super) fn heredoc_bodies(command: &str) -> Vec<String> {
    heredocs(command)
        .into_iter()
        .map(|(_, body)| body)
        .filter(|body| !body.is_empty())
        .collect()
}

/// Each heredoc as `(opener line, body)`, in command order.
fn heredocs(command: &str) -> Vec<(String, String)> {
    let lines = split_lines_outside_quotes(command);
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let Some((delim, dash)) = find_heredoc_opener(&lines[i]) else {
            i += 1;
            continue;
        };
        let opener = lines.get(i).cloned().unwrap_or_default();
        let mut body: Vec<&str> = Vec::new();
        i += 1;
        while i < lines.len() {
            let done = heredoc_ends(&lines[i], &delim, dash);
            if !done {
                if let Some(line) = lines.get(i) {
                    body.push(line);
                }
            }
            i += 1;
            if done {
                break;
            }
        }
        out.push((opener, body.join("\n")));
    }
    out
}

/// Every heredoc that writes a file, as `(target token, body)` in command
/// order: `cat > s.sh <<'EOF'`, `cat <<EOF >> s.sh`, `tee s.sh <<EOF`. The
/// target token is the lexer's spelling, so it equals the token in the
/// writer's segment.
pub(super) fn heredoc_writes(command: &str) -> Vec<(String, String)> {
    let lex = Lex {
        punct: true,
        comments: true,
    };
    heredocs(command)
        .into_iter()
        .filter_map(|(opener, body)| {
            let target = shlex_lex(&opener, lex).and_then(|toks| write_target(&toks))?;
            Some((target, body))
        })
        .collect()
}

/// The file a token run writes through `>`/`>>` or `tee`, if any.
pub(super) fn write_target(tokens: &[String]) -> Option<String> {
    for (idx, tok) in tokens.iter().enumerate() {
        let next = tokens.get(idx + 1)?;
        if REDIRECT_TOKENS.contains(&tok.as_str()) {
            let dup = (tok == ">&" || tok == "&>")
                && (is_digits(next) || is_digits(next.trim_end_matches('-')));
            if !dup {
                return Some(next.clone());
            }
        }
        if base_lower(tok) == "tee" {
            return tokens
                .get(idx + 1..)
                .unwrap_or_default()
                .iter()
                .find(|t| !t.starts_with('-'))
                .cloned();
        }
    }
    None
}

/// The joined text of every segment that directly follows a `|` or `|&`.
/// A shell runner on such a segment reads the previous stage's output as
/// its script, text the command never carries. The walk mirrors
/// command_segments_at (line join, heredoc bodies, substitution recursion)
/// so these texts match its segments exactly.
pub(super) fn pipe_fed_texts(command: &str) -> Vec<String> {
    pipe_fed_texts_at(command, 0)
}

fn pipe_fed_texts_at(command: &str, depth: usize) -> Vec<String> {
    static CONT: OnceLock<Regex> = OnceLock::new();
    let command = re(&CONT, r"\\\r?\n").replace_all(command, "");
    let lines = split_lines_outside_quotes(&command);
    let mut out = Vec::new();
    let mut heredoc: Option<(String, bool)> = None;
    for line in &lines {
        if let Some((delim, dash)) = &heredoc {
            if heredoc_ends(line, delim, *dash) {
                heredoc = None;
            }
            continue;
        }
        if !line.trim().is_empty() {
            out.extend(pipe_fed_on_line(line));
            if depth < 3 {
                for body in substitution_bodies(line) {
                    out.extend(pipe_fed_texts_at(&body, depth + 1));
                }
            }
        }
        if let Some(opener) = find_heredoc_opener(line) {
            heredoc = Some(opener);
        }
    }
    if heredoc.is_some() {
        // An unterminated body fails closed: command_segments re-judges
        // every line as a command, so those lines carry adjacency here too.
        for line in &lines {
            if !line.trim().is_empty() {
                out.extend(pipe_fed_on_line(line));
            }
        }
    }
    out
}

/// Pipe adjacency on one line: the segment after a `|` or `|&`, with
/// keywords dropped exactly as segments_one_line drops them, so the joined
/// text equals the segment's own join.
fn pipe_fed_on_line(line: &str) -> Vec<String> {
    let Some(tokens) = shlex_lex(
        line,
        Lex {
            punct: true,
            comments: true,
        },
    ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut at_start = true;
    let mut piped = false;
    for tok in tokens {
        if is_separator(&tok) {
            if !current.is_empty() {
                if piped {
                    out.push(current.join(" "));
                }
                current.clear();
            }
            at_start = true;
            piped = tok.ends_with("|&") || (tok.ends_with('|') && !tok.ends_with("||"));
            continue;
        }
        if at_start && KEYWORDS.contains(&tok.as_str()) {
            continue;
        }
        current.push(tok);
        at_start = false;
    }
    if !current.is_empty() && piped {
        out.push(current.join(" "));
    }
    out
}

/// True when a real heredoc opener has an unquoted delimiter, whose body
/// the shell expands. Quoted `<<'EOF'` is literal: the recommended escape.
/// Body lines are skipped, so a message mentioning `<<EOF` opens nothing.
pub(super) fn has_unquoted_heredoc(command: &str) -> bool {
    let lines = split_lines_outside_quotes(command);
    let mut i = 0;
    while i < lines.len() {
        let Some((delim, dash)) = find_heredoc_opener(&lines[i]) else {
            i += 1;
            continue;
        };
        let unquoted = Regex::new(&format!(r"<<-?[ \t]*{}(\s|$)", regex::escape(&delim)))
            .map(|r| r.is_match(&lines[i]))
            .unwrap_or(false);
        i += 1;
        while i < lines.len() {
            let done = heredoc_ends(&lines[i], &delim, dash);
            i += 1;
            if done {
                break;
            }
        }
        if unquoted {
            return true;
        }
    }
    false
}

#[cfg(test)]
#[path = "segments_tests.rs"]
mod tests;
