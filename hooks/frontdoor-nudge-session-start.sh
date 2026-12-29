#!/usr/bin/env bash
# fno hook: SessionStart - frontdoor nudge session start
# SessionStart hook: when the `fno` Rust front door is not active on PATH, tell
# the agent what an install would do, name the one command that runs it, and
# start NOTHING. User ruling 2026-10-01: we always tell people before we
# install anything on their machine. The agent relays the notice, asks the
# user, and only a yes runs `bash <plugin root>/.claude-plugin/postinstall.sh`
# in the open - never detached, never from a hook. Goes SILENT the moment the
# front door is active - resolved beyond this session's PATH first
# (~/.local/bin, ~/.cargo/bin): a fresh background session's PATH lacks those,
# and reading a working install as missing once started the installer over a
# live tool env (2026-10-02 gap audit, blocker 1). A proven door off PATH prints
# a one-line hint naming the path instead of installing. Stdout becomes session
# context (same plain-text convention as setup-nudge-session-start.sh).

set -uo pipefail

# Survive a caller env with no usable PATH (see worktree-write-protect.sh).
PATH="${PATH:+$PATH:}/usr/bin:/bin:/usr/sbin:/sbin"
export PATH

# The Rust front door answers a mux-only command; an old Python install has no `mux`
# subcommand and fails "No such command". This is the same probe `fno doctor`'s
# `_probe_is_mux` uses. `fno mux ls --json` is read-only, returns `[]` with no
# server, and does not need the daemon, so it is fast. Bound it anyway so a
# wedged socket can never stall session start.
HOOK_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/lib/with-timeout.sh
source "$HOOK_DIR/../scripts/lib/with-timeout.sh" 2>/dev/null || exit 0

# Resolve the front door beyond this session's PATH: a fresh background
# session does not inherit ~/.cargo/bin, and `command -v fno` alone then reads
# a working install as missing, which started the installer and force-replaced
# a live tool env mid-study (2026-10-02 gap audit, blocker 1). The shared
# resolver in hooks/lib/fno-bin.sh serves this hook and the prompt-submit twin.
source "$HOOK_DIR/lib/fno-bin.sh" 2>/dev/null || true
source "$HOOK_DIR/lib/version-compare.sh" 2>/dev/null || true
FNO_BIN="$(fno_bin)"
PLUGIN_ROOT="$(cd "$HOOK_DIR/.." && pwd)"
INSTALLER="$PLUGIN_ROOT/.claude-plugin/postinstall.sh"

# Binary and plugin versions drift when only one of them updates. Binary
# installs only: a source build's plugin.json carries a placeholder version.
# Plugin newer than the binary: the consent notice (the 2026-10-01 ruling
# holds: the hook installs nothing, a yes runs postinstall.sh, which fetches
# the binary matching plugin.json). Binary newer: one line naming the fix.
version_drift_notice() {
  [[ "$(cat "${FNO_STATE_DIR:-$HOME/.fno}/install/channel" 2>/dev/null)" == "binary" ]] || return 0
  type version_below_floor >/dev/null 2>&1 || return 0
  local plugin_v bin_v
  plugin_v="$(sed -n -E 's/^[[:space:]]*"version"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' "$PLUGIN_ROOT/.claude-plugin/plugin.json" 2>/dev/null | head -1)"
  bin_v="$(with_timeout 3 "$FNO_BIN" version --json 2>/dev/null | sed -n -E 's/.*"package"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' | head -1)"
  [[ -n "$plugin_v" && -n "$bin_v" ]] || return 0
  # A staged source tree's plugin.json is version-synced past the last
  # published release, so the installer would fetch a tarball that does not
  # exist. Only a marketplace cache install names a published version.
  [[ "$PLUGIN_ROOT" == */plugin-stage/* ]] && return 0
  if version_below_floor "$bin_v" "$plugin_v"; then
    [[ -f "$INSTALLER" ]] || return 0
    cat <<EOF
## Update the fno CLI to match the plugin? Ask the user first

The footnote plugin is at $plugin_v but the \`fno\` binary is at $bin_v. The plugin was updated alone.

What the installer does: it downloads the $plugin_v release tarball from GitHub Releases, verifies its sha256, installs the binaries into \`~/.fno/install/bin\`, and links them into \`~/.local/bin\`. It touches nothing else.

The one command that runs it: \`bash $INSTALLER\`

You (the agent) must tell the user what it does, ask, and run it only on a yes, in the open, never detached. Its output ends with \`installer exit 0\` on success.
EOF
  elif version_below_floor "$plugin_v" "$bin_v" && [[ "$PLUGIN_ROOT" == */plugins/cache/* ]]; then
    # Only a marketplace-installed plugin can be fixed by `claude plugin update`;
    # a staged source tree carries a placeholder plugin.json version.
    # A candidate's marketplace is pinned at its own tag, so `plugin update`
    # cannot move it; the wiring step can.
    local fix="claude plugin update fno@fno"
    [[ "$PLUGIN_ROOT" == */plugins/cache/fno-rc/* ]] && fix="fno config setup auto-wire"
    echo "fno: the plugin ($plugin_v) is older than the binary ($bin_v). Run: $fix, then restart Claude Code."
  fi
}
if [[ -n "$FNO_BIN" ]]; then
  # The probe's EXIT CODE is the signal (2 = an old Python fno, 124 = hung socket that
  # still proves the Rust door), so it keeps its FIXED bound: the load-aware
  # budget's silence contract cannot express "the exit code is the answer",
  # and a runner under shard load measured a 1s fork miss that turned a real
  # rc 2 into a 124 and silenced a real reminder.
  with_timeout 3 "$FNO_BIN" mux ls --json >/dev/null 2>&1
  probe_rc=$?
  # 124 means our own bound fired. A wedged socket still PROVES the Rust front
  # door is present: an old Python fno has no `mux` command and fails fast with a usage
  # error, it cannot hang here. Treating that as "not the front door" would nag a
  # user to install what they already have, every session, for as long as the
  # socket stays wedged. Now that the cap actually fires on every host rather
  # than only where Homebrew supplied timeout(1), that misread is reachable
  # everywhere, so it has to be distinguished from a real probe failure.
  if [[ $probe_rc -eq 0 || $probe_rc -eq 124 ]]; then
    if command -v fno >/dev/null 2>&1; then
      version_drift_notice
      exit 0 # `fno` on PATH IS the Rust mux front door - nothing else to remind
    fi
    # Installed but off this session's PATH. Reinstalling cannot help and can
    # only clobber the working tool env; name the path and stop.
    echo "## fno is installed, just not on this session's PATH"
    echo
    echo "\`fno\` lives at \`$FNO_BIN\`, which this session's PATH lacks. New sessions pick it up; this one can call it by that path or \`export PATH=\"\$(dirname \"$FNO_BIN\"):\$PATH\"\`."
    exit 0
  fi
fi

if [[ ! -f "$INSTALLER" ]]; then
  echo "## fno is not installed, and the plugin tree carries no installer"
  echo
  echo "Expected the installer at \`$INSTALLER\` but it is missing; reinstall the footnote plugin. Until \`fno\` is installed, commands that shell out to \`fno\` fail."
  exit 0
fi

cat <<EOF
## Install the fno CLI? Ask the user first

\`fno\` (the footnote CLI) is not installed on this machine. The plugin ships an installer, but nothing runs it without the user's explicit yes.

What the installer does: it downloads the fno release tarball from GitHub Releases, verifies its sha256, installs the binaries into \`~/.fno/install/bin\`, and links them into \`~/.local/bin\`. It touches nothing else: no Python, no uv, and no shell profile edit.
EOF

# The probe found an `fno` that is not the Rust front door (an old Python
# install): say so, so the notice never reads as "nothing of ours is here".
if [[ -n "$FNO_BIN" ]]; then
  echo
  echo "An older fno lives at \`$FNO_BIN\`, but it is not the current front door; the install replaces it."
fi

cat <<EOF

The one command that runs the install: \`bash $INSTALLER\`

You (the agent) must tell the user what it does, ask, and run it only on a yes - never unasked, never detached in the background. It takes a few minutes. Its output ends with \`installer exit 0\` on success; any other code on that final line means it failed.

On \`installer exit 0\`, do not send the user to a new session: run the \`fno\` command they asked about right here. Call \`~/.local/bin/fno\` when this session's PATH lacks \`~/.local/bin\`; bare \`fno\` works once PATH carries it. The installer edits no shell profile, so a fresh session reads nothing extra.
EOF
