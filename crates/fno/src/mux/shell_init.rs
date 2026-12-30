//! The shell-integration snippets and their CLI: what a pane's shell (or a
//! user's own rc, via `fno mux shell-init`) evals to emit OSC 133 block
//! markers and hand the pane's pinned claude theme to a claude typed by
//! hand. Moved out of `mux_cli.rs` for the shrink-only budget.

use crate::mux_cli::{EXIT_OK, EXIT_USAGE};

/// The zsh OSC 133 shell-integration snippet: `precmd` emits `D;<exit>` (the
/// just-finished command) then `A` (new prompt); `B` (command start) rides at
/// the END of `PROMPT` so it fires when the prompt finishes drawing - the
/// user's keystrokes are then echoed in the B..C window, which is what
/// rerun byte-captures as the command line (emitting B in `preexec` alongside C
/// leaves that window empty: readline has already echoed by then). `preexec`
/// emits `C` (Enter pressed, output begins). Idempotent (guarded +
/// double-eval-safe), no absolute paths (AC4-UI). A pane that eval's this
/// captures blocks (US1) and their command lines.
pub(crate) const ZSH_SHELL_INIT: &str = r#"if [ -z "${_FNO_OSC133:-}" ]; then
  _FNO_OSC133=1
  autoload -Uz add-zsh-hook
  _fno_osc133_precmd() { local e=$?; printf '\033]133;D;%s\a\033]133;A\a' "$e" }
  _fno_osc133_preexec() { printf '\033]133;C\a' }
  # A claude or codex typed with no headless subcommand waits for a job; say so.
  # Piped input is a job already.
  _fno_agent_wait() {
    [ -p /dev/stdin ] && return 1
    case "$1 " in
      'claude -p '*|'claude '*' -p '*|'claude --print '*|'claude '*' --print '*) return 1 ;;
      'codex exec '*|'codex e '*|'codex review '*|'codex update '*|'codex mcp '*|'codex plugin '*) return 1 ;;
      'claude update '*|'claude install '*|'claude doctor '*|'claude mcp '*|'claude plugin '*) return 1 ;;
      'claude '*|'codex '*) printf '\033]133;P;fno-agent\a' ;;
      *) return 1 ;;
    esac
  }
  # Tag at launch, wherever the agent sits on the line, and untag at exit so the
  # next command on the line reads busy. $1 is the line as typed.
  _fno_agent_run() {
    local typed="$1" s=0 waited=""
    shift
    _fno_agent_wait "$typed" && waited=1
    "$@" || s=$?
    [ -n "$waited" ] && printf '\033]133;P;fno-agent-done\a'
    return "$s"
  }
  add-zsh-hook precmd _fno_osc133_precmd
  add-zsh-hook preexec _fno_osc133_preexec
  PROMPT="${PROMPT}%{"$'\033]133;B\a'"%}"
  # A claude typed by hand inherits the pane's pinned theme; the mux already
  # passes --settings for spawns, and a --settings the user passed wins.
  # `function name` so a user's alias of the same name is not expanded here.
  function claude {
    case "$*" in
      *--settings*) _fno_agent_run "claude $*" command claude "$@" ;;
      *)
        if [ -n "${FNO_CLAUDE_THEME:-}" ]; then
          _fno_agent_run "claude $*" command claude --settings "{\"theme\":\"$FNO_CLAUDE_THEME\"}" "$@"
        else
          _fno_agent_run "claude $*" command claude "$@"
        fi
        ;;
    esac
  }
  # A user's own codex function keeps running, under a new name.
  _fno_codex=(command codex)
  if (( $+functions[codex] )); then
    autoload +X codex 2>/dev/null || true
    functions[_fno_user_codex]=$functions[codex]
    _fno_codex=(_fno_user_codex)
  fi
  function codex { _fno_agent_run "codex $*" "${_fno_codex[@]}" "$@" }
fi
"#;

/// The bash OSC 133 snippet: `_fno_osc133_prompt` (LAST in `PROMPT_COMMAND`)
/// emits `D;<exit>`/`A` and arms; `B` (command start) rides at the END of `PS1`
/// (`\[...\]` non-counting) so it fires when the prompt finishes drawing - the
/// user's keystrokes then echo in the B..C window that rerun
/// byte-captures as the command line. The `DEBUG` trap emits `C` on the FIRST
/// command after the prompt, then disarms - so a pipeline emits it once, and
/// the commands inside `PROMPT_COMMAND` (and a bare Enter) do not trip it. The
/// `_fno_osc133_prompt` guard skips the trap firing on the hook itself.
/// Idempotent, no absolute paths. (A pre-existing `PROMPT_COMMAND` entry plus a
/// bare Enter is the one residual edge - a rare phantom block; zsh has none.)
pub(crate) const BASH_SHELL_INIT: &str = r#"if [ -z "${_FNO_OSC133:-}" ]; then
  _FNO_OSC133=1
  _fno_osc133_armed=""
  _fno_osc133_prompt() {
    local e=$?
    printf '\033]133;D;%s\a\033]133;A\a' "$e"
    _fno_osc133_armed=1
  }
  _fno_osc133_preexec() {
    [ -z "$_fno_osc133_armed" ] && return
    [ -n "$COMP_LINE" ] && return
    case "$BASH_COMMAND" in _fno_osc133_prompt) return ;; esac
    _fno_osc133_armed=""
    printf '\033]133;C\a'
  }
  # A claude or codex typed with no headless subcommand waits for a job; say so.
  # Piped input is a job already.
  _fno_agent_wait() {
    [ -p /dev/stdin ] && return 1
    case "$1 " in
      'claude -p '*|'claude '*' -p '*|'claude --print '*|'claude '*' --print '*) return 1 ;;
      'codex exec '*|'codex e '*|'codex review '*|'codex update '*|'codex mcp '*|'codex plugin '*) return 1 ;;
      'claude update '*|'claude install '*|'claude doctor '*|'claude mcp '*|'claude plugin '*) return 1 ;;
      'claude '*|'codex '*) printf '\033]133;P;fno-agent\a' ;;
      *) return 1 ;;
    esac
  }
  # Tag at launch, wherever the agent sits on the line, and untag at exit so the
  # next command on the line reads busy. $1 is the line as typed.
  _fno_agent_run() {
    local typed="$1" s=0 waited=""
    shift
    _fno_agent_wait "$typed" && waited=1
    "$@" || s=$?
    [ -n "$waited" ] && printf '\033]133;P;fno-agent-done\a'
    return "$s"
  }
  case "$PROMPT_COMMAND" in
    *_fno_osc133_prompt*) ;;
    *) PROMPT_COMMAND="${PROMPT_COMMAND:+$PROMPT_COMMAND;}_fno_osc133_prompt" ;;
  esac
  PS1="${PS1}"'\[\033]133;B\a\]'
  trap '_fno_osc133_preexec' DEBUG
  # A claude typed by hand inherits the pane's pinned theme; the mux already
  # passes --settings for spawns, and a --settings the user passed wins.
  # `function name` so a user's alias of the same name is not expanded here.
  function claude {
    case "$*" in
      *--settings*) _fno_agent_run "claude $*" command claude "$@" ;;
      *)
        if [ -n "${FNO_CLAUDE_THEME:-}" ]; then
          _fno_agent_run "claude $*" command claude --settings "{\"theme\":\"$FNO_CLAUDE_THEME\"}" "$@"
        else
          _fno_agent_run "claude $*" command claude "$@"
        fi
        ;;
    esac
  }
  # A user's own codex function keeps running, under a new name.
  _fno_codex=(command codex)
  if declare -F codex >/dev/null; then
    eval "_fno_user_$(declare -f codex)"
    _fno_codex=(_fno_user_codex)
  fi
  function codex { _fno_agent_run "codex $*" "${_fno_codex[@]}" "$@"; }
fi
"#;

fn ground_snippet(snippet: &str, ground: Option<&str>, saved_theme: Option<&str>) -> String {
    if crate::digest_overlay::colorfgbg_is_light(ground)
        && saved_theme == Some("custom:fno:footnote-superscript")
    {
        snippet.replace(
            "          _fno_agent_run \"claude $*\" command claude \"$@\"",
            "          _fno_agent_run \"claude $*\" command claude --settings '{\"theme\":\"custom:fno:footnote-paper\"}' \"$@\"",
        )
    } else {
        snippet.to_owned()
    }
}

fn saved_claude_theme() -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Preferences {
        theme: Option<String>,
    }
    let root = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME"))?;
    let bytes = std::fs::read(std::path::Path::new(&root).join(".claude.json")).ok()?;
    serde_json::from_slice::<Preferences>(&bytes).ok()?.theme
}

/// `fno mux shell-init <zsh|bash>`: print an eval-able OSC 133 snippet so a
/// pane's shell emits command-block markers. A pane that never runs it still
/// captures ONE implicit block; a terminal whose shell already emits OSC 133
/// (Warp/iTerm) works with zero setup (AC4-EDGE) - the scanner does not care
/// who emits. An unsupported / missing shell is a one-line error (AC4-ERR).
pub fn shell_init(shell: Option<&str>, json: bool) -> i32 {
    let (snippet, completion) = match shell {
        Some("zsh") => (
            ZSH_SHELL_INIT,
            Some(crate::mux_cli::completion::zsh_script()),
        ),
        Some("bash") => (
            BASH_SHELL_INIT,
            Some(crate::mux_cli::completion::bash_script()),
        ),
        Some(other) => {
            eprintln!("fno mux shell-init: unsupported shell {other:?}; supported: zsh, bash");
            return EXIT_USAGE;
        }
        None => {
            eprintln!("fno mux shell-init: needs a shell argument: zsh|bash");
            return EXIT_USAGE;
        }
    };
    let ground = std::env::var("COLORFGBG").ok();
    let snippet = ground_snippet(snippet, ground.as_deref(), saved_claude_theme().as_deref());
    let completion = completion.unwrap_or_default();
    // --json keeps the envelope additive: the snippet is byte-identical, and
    // the completion generated from the typed tree rides its own field. The
    // default prints both for `eval "$(fno mux shell-init zsh)"`.
    if json {
        println!(
            "{}",
            serde_json::json!({
                "shell": shell.unwrap_or(""),
                "snippet": snippet,
                "completion": completion,
            })
        );
    } else {
        print!("{snippet}");
        print!("{completion}");
    }
    EXIT_OK
}

#[cfg(test)]
mod tests {
    use super::{ground_snippet, BASH_SHELL_INIT, ZSH_SHELL_INIT};

    /// The shell-init hook is behavioral: with the pane's theme pinned, a
    /// plain `claude` call grows the `--settings` flag; a `--settings` the
    /// user passed wins; nothing pinned passes through untouched, except a
    /// saved Superscript theme on light ground, which gets its light twin. bash runs
    /// everywhere this suite runs; zsh may be absent on CI images, and the
    /// zsh hook carries the same body. dash (the ubuntu /bin/sh) has no
    /// DEBUG trap, so the bash snippet runs under bash.
    #[test]
    fn the_shell_init_hook_themes_a_hand_typed_claude() {
        let scratch = std::env::temp_dir().join(format!("fno-test-hook-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).expect("scratch bin dir");
        crate::write_exec_stub(&scratch, "claude", "#!/bin/sh\nprintf '%s ' \"$@\"\n");

        let run = |snippet: &str, theme: &str, args: &str, shell: &str| {
            let mut script = String::from("set -e\n");
            script.push_str(&format!("export PATH={}:$PATH\n", scratch.display()));
            script.push_str(&format!("export FNO_CLAUDE_THEME={theme}\n"));
            script.push_str(snippet);
            script.push('\n');
            script.push_str(&format!("{args}\n"));
            let out = std::process::Command::new(shell)
                .arg("-c")
                .arg(&script)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("shell runs")
                .wait_with_output()
                .expect("shell waits");
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
            )
        };

        let pinned = "custom:fno:footnote-paper";
        let (ok, stdout) = run(BASH_SHELL_INIT, pinned, "claude --version", "bash");
        assert!(ok, "bash pinned: script failed");
        assert!(
            stdout.contains(r#"--settings {"theme":"custom:fno:footnote-paper"}"#),
            "bash pinned: no injected settings in {stdout:?}"
        );
        assert!(
            stdout.contains("--version"),
            "bash pinned: the original args survive: {stdout:?}"
        );

        // A --settings the user passed wins over the pinned theme.
        let (ok, stdout) = run(
            BASH_SHELL_INIT,
            pinned,
            "claude --settings '{\"theme\":\"x\"}' --version",
            "bash",
        );
        assert!(ok, "bash user-settings: script failed");
        assert!(
            stdout.contains(r#"{"theme":"x"}"#),
            "bash user-settings: the user's own settings must survive: {stdout:?}"
        );
        assert!(
            !stdout.contains("footnote-paper"),
            "bash user-settings: the pinned theme must not leak past a user --settings: {stdout:?}"
        );

        // Nothing pinned: passthrough, no injection.
        let (ok, stdout) = run(BASH_SHELL_INIT, "", "claude --version", "bash");
        assert!(ok, "bash unpinned: script failed");
        assert!(
            !stdout.contains("--settings"),
            "bash unpinned: passthrough must not inject: {stdout:?}"
        );

        for (ground, expected) in [
            (Some("0;15"), "footnote-paper"),
            (Some("15;0"), ""),
            (None, ""),
        ] {
            for (shell, snippet) in [("bash", BASH_SHELL_INIT), ("zsh", ZSH_SHELL_INIT)] {
                if std::process::Command::new(shell)
                    .arg("-c")
                    .arg("exit 0")
                    .status()
                    .is_err()
                {
                    continue;
                }
                let snippet =
                    ground_snippet(snippet, ground, Some("custom:fno:footnote-superscript"));
                let (ok, stdout) = run(&snippet, "", "claude --version", shell);
                assert!(ok, "{shell} unpinned: script failed");
                assert_eq!(stdout.contains("--settings"), !expected.is_empty());
                assert!(
                    stdout.contains(expected),
                    "{shell} ground {ground:?}: {stdout:?}"
                );
                let (ok, stdout) = run(&snippet, "", "claude --settings=mine --version", shell);
                assert!(ok && stdout.contains("--settings=mine"));
                assert!(!stdout.contains("custom:fno:"), "{stdout:?}");
            }
        }

        for saved in [
            None,
            Some("dark"),
            Some("custom:fno:other"),
            Some("custom:fno:footnote-paper"),
        ] {
            for (shell, snippet) in [("bash", BASH_SHELL_INIT), ("zsh", ZSH_SHELL_INIT)] {
                if std::process::Command::new(shell)
                    .arg("-c")
                    .arg("exit 0")
                    .status()
                    .is_err()
                {
                    continue;
                }
                let snippet = ground_snippet(snippet, Some("0;15"), saved);
                let (ok, stdout) = run(&snippet, "", "claude --version", shell);
                assert!(
                    ok && !stdout.contains("--settings"),
                    "{shell} saved {saved:?}: {stdout:?}"
                );
            }
        }

        let has_zsh = std::process::Command::new("zsh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .is_ok();

        // A launch that waits for a job is tagged wherever it sits on the
        // line, and untagged at exit.
        crate::write_exec_stub(&scratch, "codex", "#!/bin/sh\nprintf 'ran '\n");
        let mut shells = vec![(BASH_SHELL_INIT, "bash")];
        if has_zsh {
            shells.push((ZSH_SHELL_INIT, "zsh"));
        }
        for (snippet, shell) in shells {
            for (line, tagged) in [
                ("claude", true),
                ("codex -m some-model", true),
                ("cd / && codex", true),
                ("cd /; true; claude", true),
                ("codex; true", true),
                ("echo hi | codex", false),
                ("claude -p hi", false),
                ("codex exec hi", false),
                ("claude update", false),
            ] {
                let (ok, stdout) = run(snippet, "", line, shell);
                assert!(ok, "{shell} {line}: script failed");
                let start = stdout.contains("133;P;fno-agent\u{7}");
                let end = stdout.contains("133;P;fno-agent-done\u{7}");
                assert_eq!((start, end), (tagged, tagged), "{shell} {line}: {stdout:?}");
            }
            let own = format!("codex() {{ command codex; printf 'own '; }}\n{snippet}");
            let (ok, stdout) = run(&own, "", "codex", shell);
            assert!(ok, "{shell} own function: script failed");
            assert!(
                stdout.contains("fno-agent-done") && stdout.contains("own "),
                "{shell} own function is tagged and still runs: {stdout:?}"
            );
        }

        if has_zsh {
            let (ok, stdout) = run(ZSH_SHELL_INIT, pinned, "claude --version", "zsh");
            assert!(ok, "zsh pinned: script failed");
            assert!(
                stdout.contains(r#"--settings {"theme":"custom:fno:footnote-paper"}"#),
                "zsh pinned: no injected settings in {stdout:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&scratch);
    }
}
