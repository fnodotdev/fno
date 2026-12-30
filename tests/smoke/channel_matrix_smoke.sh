#!/usr/bin/env bash
# Install-channel matrix driver: one row per invocation; the row list lives in
# .github/workflows/install-channels.yml.
#
# Each row installs footnote the way that channel's user would, on a clean
# machine (fresh HOME, reduced PATH, no XDG_* / FNO_* inheritance), then runs
# the shared smoke: fno --version, fno-agent --version, fno mux ls --json,
# and a backlog idea -> get round trip in a scratch git repo. Exit 0 = the
# channel works; exit 1 = it does not; exit 42 = the runner was dirty (uv, fno
# or fno-agent resolvable before install) and the row is not scoreable; exit
# 3 = the driver and the workflow disagree about the row itself.
#
# A row may legitimately fail: the workflow's expect field says which rows are
# supposed to fail today and names the node whose work flips them. This driver
# only reports what it observed.
set -uo pipefail

ROW="${1:?usage: channel_matrix_smoke.sh <row-id>}"
# macOS legs of a row share the row's body; the workflow suffixes their ids.
ROW_KEY="${ROW%-macos}"

fail=0
pass() {
  printf 'PASS[%s] %s\n' "$1" "$2"
}
miss() {
  printf 'FAIL[%s] %s\n' "$1" "$2"
  fail=1
}
run_capture() {
  OUT="$("$@" 2>&1)"
  RC=$?
}
# run_capture_bounded MAX_SECONDS cmd...: run_capture with a wall-clock bound.
# Homebrew's own fetches (update metadata, bottles) have no mid-transfer
# deadline, so a stalled ghcr.io/PyPI read sat silent past the 1500s row
# watchdog and scored rc=43 (2026-10-06, twice). A bound here turns that stall
# into an honest rc=124 the row scores as a channel failure. Output tees to a
# file either way so a miss message can name the phase brew died in.
run_capture_bounded() {
  local max="$1" pid waited=0 log="$BASE/capture-bounded.log"
  shift
  "$@" >"$log" 2>&1 &
  pid=$!
  while kill -0 "$pid" 2>/dev/null; do
    if [ "$waited" -ge "$max" ]; then
      break
    fi
    sleep 5
    waited=$((waited + 5))
  done
  if ! kill -0 "$pid" 2>/dev/null; then
    wait "$pid" 2>/dev/null
    RC=$?
    OUT="$(cat "$log")"
    return 0
  fi
  # The bound fired. TERM the job AND its live children: brew's auto-update
  # phase runs git/curl beneath it, and a plain TERM to the wrapper can leave
  # the tree running while wait returns. Grace-wait, then KILL, then reap;
  # no step here can block past the grace bound.
  echo "bound fired at ${waited}s on pid ${pid} ($(printf '%s' "$*" | head -1))"
  pkill -TERM -P "$pid" 2>/dev/null
  kill -TERM "$pid" 2>/dev/null
  local grace=0
  while kill -0 "$pid" 2>/dev/null && [ "$grace" -lt 10 ]; do
    sleep 1
    grace=$((grace + 1))
  done
  if kill -0 "$pid" 2>/dev/null; then
    echo "bound kill: pid ${pid} survived TERM, escalating to KILL"
    pkill -KILL -P "$pid" 2>/dev/null
    kill -KILL "$pid" 2>/dev/null
  fi
  wait "$pid" 2>/dev/null
  echo "bound kill done on pid ${pid}; last output: $(tail -3 "$log" | tr '\n' ' ')"
  OUT="exceeded the ${max}s bound; last output: $(tail -3 "$log" | tr '\n' ' ')"
  RC=124
}
# The bound helper self-checks its two modes once the scratch base exists: a
# bounded command keeps its real rc, and an overrun is killed at the bound with
# rc=124 (every row runs this, so a regression here fails loudly on the
# runner, not silently someday).

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

# --- clean machine -----------------------------------------------------------
# Fresh HOME, pristine SHELL (uv's profile edit refuses without one), no
# inherited XDG/FNO state. Runner tool locations are captured while the full
# PATH is still live; rows re-add only their own prerequisites.
# Under /tmp: the macOS default temp path is too long for a unix socket.
BASE="$(mktemp -d /tmp/row.XXXXXX)"
BASE="$(cd "$BASE" && pwd -P)"
trap 'rm -rf "$BASE"' EXIT
mkdir -p "$BASE/home" "$BASE/work"
run_capture_bounded 5 /usr/bin/false
[ "$RC" -eq 1 ] || { echo "bounded capture lost the real rc (got $RC, want 1)"; exit 1; }
run_capture_bounded 1 sleep 9
[ "$RC" -eq 124 ] || { echo "bounded capture did not fire at the bound (got $RC, want 124)"; exit 1; }

RUNNER_NODE_BIN=""
if command -v node >/dev/null 2>&1; then
  RUNNER_NODE_BIN="$(dirname "$(command -v node)")"
fi
RUNNER_CARGO_BIN=""
if [ -x "$HOME/.cargo/bin/cargo" ]; then
  RUNNER_CARGO_BIN="$HOME/.cargo/bin"
fi

export HOME="$BASE/home"
export SHELL="${SHELL:-/bin/bash}"
# The reduced PATH every row starts from; rows re-add only their own
# prerequisites, so the row scores the channel, not the runner image.
export PATH="/usr/bin:/bin:/usr/sbin:/sbin"
unset PYTHONPATH
unset XDG_CACHE_HOME XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_BIN_HOME
unset FNO_VERSION FNO_INSTALL_TARBALL FNO_INSTALL_DIR FNO_NO_MODIFY_PATH
unset CLAUDE_CONFIG_DIR CLAUDE_PLUGIN_DATA CODEX_HOME CODEX_PLUGIN_CACHE
unset UV_TOOL_DIR UV_TOOL_BIN_DIR
# The scrub contract: prove the unsets took. An inherited PYTHONPATH would put
# the source tree ahead of the installed artifact on sys.path.
[ -z "${PYTHONPATH:-}" ] || { echo "PYTHONPATH survived the clean-machine unset"; exit 1; }

# Refuse a dirty machine: uv, fno or fno-agent resolvable before install means
# the row would score the runner, not the channel. Every row calls this FIRST,
# before it installs any prerequisite of its own.
assert_clean_machine() {
  dirty=""
  for b in uv fno fno-agent; do
    command -v "$b" >/dev/null 2>&1 && dirty="$dirty $b"
  done
  if [ -n "$dirty" ]; then
    printf 'FAIL[env]%s resolvable on the reduced PATH before install\n' "$dirty"
    exit 42
  fi
}

# newest_release_version: the newest stable release tag on fnodotdev/fno, v
# stripped. PyPI is a frozen bridge whose newest entry (an rc with no release
# here) would route every pinned row at a tag that carries no assets.
newest_release_version() {
  local tags v
  tags="$(git ls-remote --tags --refs https://github.com/fnodotdev/fno 'refs/tags/v*')" || return 1
  # A bare tag with no release (a renamed release leaves one behind) is no install source.
  for v in $(printf '%s\n' "$tags" | awk -F'refs/tags/' '{print $2}' \
    | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sort -Vr | sed 's/^v//'); do
    if curl -fsIL -o /dev/null "https://github.com/fnodotdev/fno/releases/download/v$v/fno-agent-linux-x64.tar.gz"; then
      printf '%s\n' "$v"
      return 0
    fi
  done
  return 2
}

# no_release_row <status>: status 2 means only internal-v* releases exist, so the
# row has no stable v* build to install and passes; any other status is a miss.
no_release_row() {
  if [ "$1" -eq 2 ]; then
    pass "release" "no stable v* release published (internal-v* only); row skipped"
  else
    miss "release" "could not read the newest release version"
  fi
}

# --- shared smoke ------------------------------------------------------------
shared_smoke() {
  # $@ = candidate directories holding the installed fno / fno-agent binaries;
  # the first one carrying an fno binary wins (channels disagree about where
  # the binaries land).
  local bin_dir="" agents_bin="" d
  for d in "$@"; do
    if [ -x "$d/fno" ]; then
      bin_dir="$d"
      break
    fi
  done
  if [ -z "$bin_dir" ]; then
    miss "install" "no fno binary in any of: $*"
    return 1
  fi
  export PATH="$bin_dir:$PATH"

  run_capture "$bin_dir/fno" --version
  if [ "$RC" -eq 0 ] && printf '%s' "$OUT" | grep -qE 'fno[[:space:]]+[0-9]+\.[0-9]+'; then
    pass "version" "fno --version answers"
  else
    miss "version" "rc=$RC out: $(printf '%s' "$OUT" | tail -1)"
  fi

  # The agents binary need not sit beside the front door. Search every
  # candidate; fall back to beside-the-front-door so the miss message names
  # the expected spot.
  for d in "$@"; do
    if [ -x "$d/fno-agent" ]; then
      agents_bin="$d/fno-agent"
      break
    fi
  done
  agents_bin="${agents_bin:-$bin_dir/fno-agent}"
  run_capture "$agents_bin" --version
  if [ "$RC" -eq 0 ]; then
    pass "agents-version" "fno-agent --version answers"
  else
    miss "agents-version" "rc=$RC out: $(printf '%s' "$OUT" | tail -1)"
  fi

  run_capture "$bin_dir/fno" mux ls --json
  if [ "$RC" -eq 0 ]; then
    pass "mux" "fno mux ls --json answers natively"
  else
    miss "mux" "rc=$RC out: $(printf '%s' "$OUT" | tail -1)"
  fi

  local repo="$BASE/work/repo"
  mkdir -p "$repo"
  git -C "$repo" init -q
  run_capture "$bin_dir/fno" backlog idea "channel smoke" --audience internal --why "smoke probe needs a node" --done-means "probe node exists" --no-epic "This isolated node checks the installed channel round trip" --difficulty low --json
  if [ "$RC" -ne 0 ] && printf '%s' "$OUT" | grep -q "No such option"; then
    run_capture "$bin_dir/fno" backlog idea "channel smoke" --audience internal --why "smoke probe needs a node" --done-means "probe node exists" --difficulty low --json
  fi
  if [ "$RC" -ne 0 ] && printf '%s' "$OUT" | grep -q "No such option"; then
    # A build predating the required who/why flags: the channel's contract
    # is the round trip, not the doors; the flags ride the release.
    run_capture "$bin_dir/fno" backlog idea "channel smoke" --difficulty low --json
  fi
  if [ "$RC" -ne 0 ]; then
    miss "backlog-idea" "rc=$RC out: $(printf '%s' "$OUT" | tail -2)"
    return 1
  fi
  local node_id
  node_id="$(printf '%s' "$OUT" | python3 -c 'import json,sys
try:
    d = json.load(sys.stdin)
except Exception:
    print(""); raise SystemExit
print(d.get("id") or d.get("node_id") or "")' 2>/dev/null)"
  if [ -z "$node_id" ]; then
    node_id="$(printf '%s' "$OUT" | grep -oE '"id"[[:space:]]*:[[:space:]]*"[^"]+"' | head -1 | sed 's/.*: *"//; s/"$//')"
  fi
  if [ -z "$node_id" ]; then
    miss "backlog-idea" "created a node but no id in the output: $(printf '%s' "$OUT" | tail -2)"
    return 1
  fi
  run_capture "$bin_dir/fno" backlog get "$node_id"
  if [ "$RC" -eq 0 ]; then
    pass "backlog-get" "idea -> get round trip answered"
  else
    miss "backlog-get" "rc=$RC out: $(printf '%s' "$OUT" | tail -2)"
  fi
}

# wait_for_installer_exit: poll a postinstall log for its terminal
# "installer exit N" line. Prints N and returns 0 when seen; prints "no-log"
# and returns 2 when the log never appears within 60s (the installer never
# started); prints "timeout" and returns 1 when the bound fires first.
wait_for_installer_exit() {
  local log="$1"
  local max="${2:-600}"
  local waited=0
  local line
  while [ "$waited" -lt 60 ]; do
    [ -f "$log" ] && break
    sleep 5
    waited=$((waited + 5))
  done
  if [ ! -f "$log" ]; then
    printf 'no-log\n'
    return 2
  fi
  while [ "$waited" -lt "$max" ]; do
    line="$(grep -E '^installer exit [0-9]+$' "$log" | tail -1)"
    if [ -n "$line" ]; then
      printf '%s\n' "${line##* }"
      return 0
    fi
    sleep 5
    waited=$((waited + 5))
  done
  printf 'timeout\n'
  return 1
}

# score_plugin_session: shared scoring for the two plugin-session rows.
# $1 = postinstall log path, $2 = bin dir to smoke once installed.
score_plugin_session() {
  local code
  code="$(wait_for_installer_exit "$1")"
  case "$code" in
    no-log)
      miss "installer" "session start never started the installer (no log at $1)"
      ;;
    timeout)
      miss "installer" "no 'installer exit' line within the wait (log $1)"
      ;;
    0)
      pass "installer" "installer exit 0"
      shared_smoke "$2"
      ;;
    *)
      miss "installer" "installer exit $code: $(tail -2 "$1" 2>/dev/null | tr '\n' ' ')"
      ;;
  esac
}

# install_cli_via_npm: install one npm package into a private prefix and put
# its bin on PATH. $1 = package name.
install_cli_via_npm() {
  if [ -z "$RUNNER_NODE_BIN" ]; then
    miss "env" "node not found on the runner image"
    return 1
  fi
  local npm_prefix="$BASE/npm"
  export PATH="$RUNNER_NODE_BIN:$PATH"
  run_capture npm install -g --prefix "$npm_prefix" "$1"
  if [ "$RC" -ne 0 ]; then
    miss "cli-install" "npm install $1 failed rc=$RC: $(printf '%s' "$OUT" | tail -1)"
    return 1
  fi
  export PATH="$npm_prefix/bin:$PATH"
  return 0
}

install_uv_astral() {
  run_capture sh -c 'curl -fsSL https://astral.sh/uv/install.sh | sh'
  if [ "$RC" -ne 0 ] || [ ! -x "$HOME/.local/bin/uv" ]; then
    miss "uv-install" "Astral uv installer failed rc=$RC: $(printf '%s' "$OUT" | tail -1)"
    return 1
  fi
  export PATH="$HOME/.local/bin:$PATH"
  return 0
}

# --- rows --------------------------------------------------------------------
# Every row asserts a clean machine FIRST; only then does it add its own
# channel prerequisites and install.

row_claude_marketplace() {
  assert_clean_machine
  install_cli_via_npm @anthropic-ai/claude-code || return 0
  export CLAUDE_CONFIG_DIR="$BASE/claude-config"
  # The plugin install clones the marketplace repo through git; a fresh
  # machine has no SSH keys, so rewrite the remote to HTTPS for this row.
  git config --global url."https://github.com/".insteadOf "git@github.com:"
  run_capture claude plugin marketplace add fnodotdev/fno
  if [ "$RC" -ne 0 ]; then
    miss "marketplace-add" "rc=$RC: $(printf '%s' "$OUT" | tail -1)"
    return 0
  fi
  pass "marketplace-add" "marketplace added"
  run_capture claude plugin install fno@fno
  if [ "$RC" -eq 0 ]; then
    pass "install" "plugin installed"
  else
    miss "install" "rc=$RC: $(printf '%s' "$OUT" | tail -1)"
  fi
}

# Copies the checked-out tree into scratch so the row never dirties the
# workspace checkout, and stamps plugin.json to the newest published version so
# the installer's channel math targets a real release.
copy_tree_to_scratch() {
  local dest="$1"
  mkdir -p "$dest"
  git archive HEAD | tar -x -C "$dest"
}

row_claude_plugin_session() {
  assert_clean_machine
  local tree="$BASE/tree"
  copy_tree_to_scratch "$tree"
  local version
  version="$(newest_release_version)" || { no_release_row $?; return 0; }
  awk -v v="$version" '{
    gsub(/"version"[[:space:]]*:[[:space:]]*"[^"]*"/, "\"version\": \"" v "\"")
    print
  }' "$tree/.claude-plugin/plugin.json" > "$tree/.claude-plugin/plugin.json.new"
  mv "$tree/.claude-plugin/plugin.json.new" "$tree/.claude-plugin/plugin.json"
  export CLAUDE_PLUGIN_DATA="$BASE/plugin-data"
  # The session-start hook runs nothing: it prints the consent notice. This
  # row is the consenting user: assert the notice (and that no installer
  # started), then run the installer the way a consenting user does and score
  # its captured output.
  local notice="$BASE/notice.log"
  bash "$tree/hooks/context-run.sh" claude-session-start >"$notice" 2>&1
  if grep -q "Ask the user first" "$notice" && [ ! -e "$CLAUDE_PLUGIN_DATA/postinstall.log" ]; then
    pass "notice" "session start printed the consent notice and started nothing"
  else
    miss "notice" "session start did not print the consent notice cleanly: $(head -3 "$notice")"
  fi
  mkdir -p "$CLAUDE_PLUGIN_DATA"
  bash "$tree/.claude-plugin/postinstall.sh" >"$CLAUDE_PLUGIN_DATA/postinstall.log" 2>&1
  score_plugin_session "$CLAUDE_PLUGIN_DATA/postinstall.log" "$HOME/.local/bin"
}

row_codex_plugin_session() {
  assert_clean_machine
  install_cli_via_npm @openai/codex || return 0
  # codex refuses a CODEX_HOME that does not exist yet.
  mkdir -p "$BASE/codex-home"
  export CODEX_HOME="$BASE/codex-home"
  # Same stamp as row_claude_plugin_session: the checkout's plugin.json can
  # lead the registry (main bumped to 0.5.0 before PyPI saw it), and a pinned
  # install of an unpublished version degrades to a source install that has
  # no `fno` front door. The channel math must target a real release.
  local tree="$BASE/codex-tree"
  copy_tree_to_scratch "$tree"
  # Exercise this candidate, as developer staging and generated trees do.
  jq '.plugins |= map(if .name == "fno" then .source = {source:"local",path:"."} else . end)' \
    "$tree/.agents/plugins/marketplace.json" > "$tree/.agents/plugins/marketplace.json.new"
  mv "$tree/.agents/plugins/marketplace.json.new" "$tree/.agents/plugins/marketplace.json"
  local version
  version="$(newest_release_version)" || { no_release_row $?; return 0; }
  awk -v v="$version" '{
    gsub(/"version"[[:space:]]*:[[:space:]]*"[^"]*"/, "\"version\": \"" v "\"")
    print
  }' "$tree/.claude-plugin/plugin.json" > "$tree/.claude-plugin/plugin.json.new"
  mv "$tree/.claude-plugin/plugin.json.new" "$tree/.claude-plugin/plugin.json"
  run_capture codex plugin marketplace add "$tree"
  if [ "$RC" -ne 0 ]; then
    miss "marketplace-add" "rc=$RC: $(printf '%s' "$OUT" | tail -1)"
    return 0
  fi
  run_capture codex plugin add fno@fno
  if [ "$RC" -ne 0 ]; then
    miss "plugin-add" "rc=$RC: $(printf '%s' "$OUT" | tail -1)"
    return 0
  fi
  local installed_hook
  installed_hook="$(find "$CODEX_HOME" -name context-run.sh -path '*/hooks/*' 2>/dev/null | head -1)"
  if [ -z "$installed_hook" ]; then
    miss "plugin-tree" "installed plugin tree has no hooks/context-run.sh"
    return 0
  fi
  # Same consent shape as the claude row: assert the notice, then run the
  # installer as the consenting user and score its captured output.
  local notice="$BASE/notice-codex.log"
  bash "$(dirname "$installed_hook")/context-run.sh" codex-session-start >"$notice" 2>&1
  if grep -q "Ask the user first" "$notice" && [ ! -e "$HOME/.local/state/fno/plugin-install/postinstall.log" ]; then
    pass "notice" "session start printed the consent notice and started nothing"
  else
    miss "notice" "session start did not print the consent notice cleanly: $(head -3 "$notice")"
  fi
  mkdir -p "$HOME/.local/state/fno/plugin-install"
  bash "$tree/.claude-plugin/postinstall.sh" >"$HOME/.local/state/fno/plugin-install/postinstall.log" 2>&1
  score_plugin_session "$HOME/.local/state/fno/plugin-install/postinstall.log" "$HOME/.local/bin"
}

# Every fetch of fno.sh here sends x-fno-probe, so the Worker leaves it out of
# the install count. A CI matrix is not a user.
row_fno_sh_served() {
  assert_clean_machine
  run_capture sh -c 'curl -fsSL -H x-fno-probe:1 https://fno.sh | sh'
  if [ "$RC" -ne 0 ]; then
    miss "install" "curl | sh rc=$RC: $(printf '%s' "$OUT" | tail -1)"
    return 0
  fi
  shared_smoke "$HOME/.local/bin"
}

# The released front door must refresh itself: the first thing a returning user
# types. Expected to fail until a release carries the upgrade path.
row_fno_update_released() {
  assert_clean_machine
  run_capture sh -c 'curl -fsSL -H x-fno-probe:1 https://fno.sh | sh'
  if [ "$RC" -ne 0 ]; then
    miss "install" "curl | sh rc=$RC: $(printf '%s' "$OUT" | tail -1)"
    return 0
  fi
  export PATH="$HOME/.local/bin:$PATH"
  run_capture fno update
  if [ "$RC" -eq 0 ]; then
    pass "update" "fno update refreshed a release install"
  else
    miss "update" "fno update rc=$RC: $(printf '%s' "$OUT" | tail -1)"
  fi
}

row_fno_sh_head() {
  assert_clean_machine
  local version
  version="$(newest_release_version)" || { no_release_row $?; return 0; }
  run_capture env FNO_VERSION="$version" sh "$REPO_ROOT/scripts/install/fno.sh"
  if [ "$RC" -ne 0 ]; then
    miss "install" "fno.sh rc=$RC: $(printf '%s' "$OUT" | tail -2 | tr '\n' ' ')"
    return 0
  fi
  shared_smoke "$HOME/.local/bin"
}

# The Worker pins a release tag, so the served bytes lag a release whenever
# the pin is not bumped. Compare against the newest stable tag; bytes-only,
# the served rows above already prove installability.
row_fno_sh_fresh() {
  local tag
  tag="$(git ls-remote --tags --refs https://github.com/fnodotdev/fno 'refs/tags/v*' \
    | awk -F'refs/tags/' '{print $2}' \
    | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -1)"
  if [ -z "$tag" ]; then
    miss "fresh" "could not read the newest stable tag from fnodotdev/fno"
    return 0
  fi
  curl -fsSL -H x-fno-probe:1 https://fno.sh > "$BASE/served.out" 2>/dev/null
  _served_rc=$?
  curl -fsSL "https://raw.githubusercontent.com/fnodotdev/fno/$tag/scripts/install/fno.sh" > "$BASE/released.out" 2>/dev/null
  _released_rc=$?
  if [ "$_served_rc" -ne 0 ] || [ ! -s "$BASE/served.out" ]; then
    miss "fresh" "fno.sh fetch failed (curl rc=$_served_rc; worker unreachable or 502); the worker fails closed, check its deploy"
    return 0
  fi
  if [ "$_released_rc" -ne 0 ] || [ ! -s "$BASE/released.out" ]; then
    miss "fresh" "could not fetch scripts/install/fno.sh at $tag (curl rc=$_released_rc); row unscoreable this run, not a stale pin"
    return 0
  fi
  if cmp -s "$BASE/served.out" "$BASE/released.out"; then
    pass "fresh" "fno.sh serves the same bytes as $tag"
  else
    miss "fresh" "fno.sh is stale against $tag; bump the fno-web Worker INSTALL_SCRIPT_URL pin to $tag and redeploy"
  fi
}

row_install_sh_alias() {
  assert_clean_machine
  curl -fsSL -H x-fno-probe:1 https://fno.sh > "$BASE/root.out" 2>/dev/null
  curl -fsSL -H x-fno-probe:1 https://fno.sh/install.sh > "$BASE/alias.out" 2>/dev/null
  if cmp -s "$BASE/root.out" "$BASE/alias.out" && [ -s "$BASE/root.out" ]; then
    pass "alias" "install.sh serves the same bytes as the domain root"
  else
    miss "alias" "install.sh and the domain root diverge"
  fi
}

row_brew() {
  assert_clean_machine
  export PATH="/opt/homebrew/bin:$PATH"
  echo "row brew: install starting under the 900s bound"
  # 900s: a cold brew install (auto-update + bottles) fits well under
  # it, so a stalled fetch scores as an honest fail here instead of a row
  # hang against the 2400s watchdog.
  run_capture_bounded 900 brew install fnodotdev/fno/fno
  if [ "$RC" -ne 0 ]; then
    miss "brew-install" "rc=$RC: $(printf '%s' "$OUT" | tail -2 | tr '\n' ' ')"
    return 0
  fi
  shared_smoke "/opt/homebrew/bin"
}

row_cargo() {
  assert_clean_machine
  if [ -n "$RUNNER_CARGO_BIN" ]; then
    # The image's rustup proxies live here; RUSTUP_HOME stays at its default.
    # Some images ship rustup with no default toolchain; pick one.
    export PATH="$RUNNER_CARGO_BIN:$PATH"
    rustup show active-toolchain >/dev/null 2>&1 || rustup default stable
  else
    # No rust on the image: install a private minimal toolchain.
    export RUSTUP_HOME="$BASE/rustup"
    export CARGO_HOME="$BASE/cargo-home"
    run_capture sh -c 'curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --no-modify-path'
    if [ "$RC" -ne 0 ] || [ ! -x "$CARGO_HOME/bin/cargo" ]; then
      miss "rustup" "rustup install rc=$RC: $(printf '%s' "$OUT" | tail -1)"
      return 0
    fi
    export PATH="$CARGO_HOME/bin:$PATH"
  fi
  # Fresh CARGO_HOME for the preinstalled branch too, so `cargo install`
  # lands in scratch instead of the image's own store.
  export CARGO_HOME="$BASE/cargo-home"
  mkdir -p "$CARGO_HOME"
  # The front door and the sibling binaries are two crates; one crate alone
  # leaves `fno-agent` missing and every agents command refusing to exec.
  run_capture cargo install fno fno-agent
  if [ "$RC" -ne 0 ]; then
    miss "cargo-install" "rc=$RC: $(printf '%s' "$OUT" | tail -2 | tr '\n' ' ')"
    return 0
  fi
  shared_smoke "$CARGO_HOME/bin"
}

row_skills_sh() {
  assert_clean_machine
  install_cli_via_npm skills || return 0
  cd "$BASE/work"
  # Install from THIS checkout, not from GitHub main: the row scores the PR's
  # own skill (the no-CLI fallback sentence lands with the PR that writes it).
  run_capture npx --yes skills add "$REPO_ROOT" --skill tdd --agent '*' -y
  if [ "$RC" -ne 0 ]; then
    miss "skills-add" "rc=$RC: $(printf '%s' "$OUT" | tail -1)"
    return 0
  fi
  local skill_md
  skill_md="$(find "$BASE" "$HOME" -name SKILL.md -path '*tdd*' 2>/dev/null | head -1)"
  if [ -z "$skill_md" ]; then
    miss "skill-installed" "no tdd SKILL.md found under the install cwd or HOME"
    return 0
  fi
  if grep -qF "project's own test command" "$skill_md"; then
    pass "skill-installed" "tdd SKILL.md installed and carries the no-CLI fallback"
  else
    miss "skill-installed" "installed tdd SKILL.md hard-requires the fno CLI (no fallback sentence)"
  fi
}

row_fno_sh_nightly() {
  # An install run from inside a NIGHTLY tree must land the nightly release
  # tarball, not the latest stable one. Stamp a scratch tree with the dev
  # spelling the nightly tag carries (read off the nightly release title,
  # "nightly <version>"), run scripts/install/fno.sh from inside it, and
  # require that exact dev version back from the installed front door.
  assert_clean_machine
  local plat release_json version
  plat="$(bash -c "source '$REPO_ROOT/scripts/release/plugin-version.sh' && plugin_tarball_platform \"\$(uname -s)\" \"\$(uname -m)\"")"
  if [ -z "$plat" ]; then
    miss "platform" "no release tarball for $(uname -s)/$(uname -m)"
    return 0
  fi
  # An authenticated read lifts GitHub's anonymous API throttle; stay
  # anonymous when no token is set (local runs).
  nightly_auth=()
  token="${GH_TOKEN:-${GITHUB_TOKEN:-}}"
  if [ -n "$token" ]; then
    nightly_auth=(-H "Authorization: Bearer $token")
  fi
  release_json="$(curl -fsSL ${nightly_auth[@]+"${nightly_auth[@]}"} "https://api.github.com/repos/fnodotdev/fno/releases/tags/nightly" 2>/dev/null)"
  if ! printf '%s' "$release_json" | grep -qF "\"name\": \"fno-agent-$plat.tar.gz\""; then
    miss "nightly" "no fno-agent-$plat.tar.gz on the nightly release (API read failed or unsupported platform)"
    return 0
  fi
  version="$(printf '%s' "$release_json" | sed -n -E 's/^  "name": "nightly ([^"]+)",?$/\1/p' | head -n 1)"
  if [ -z "$version" ]; then
    miss "nightly" "could not read the version off the nightly release title"
    return 0
  fi
  local tree="$BASE/nightly-tree"
  copy_tree_to_scratch "$tree"
  # PEP 440 -> the semver spelling the nightly stamp commits (release.yml).
  local semver
  semver="$(printf '%s' "$version" | sed -E 's/\.dev([0-9]+)$/-dev.\1/; s/rc([0-9]+)$/rc\1/')"
  for manifest in .claude-plugin/plugin.json .codex-plugin/plugin.json; do
    awk -v v="$semver" '{
      gsub(/"version"[[:space:]]*:[[:space:]]*"[^"]*"/, "\"version\": \"" v "\"")
      print
    }' "$tree/$manifest" > "$tree/$manifest.new" && mv "$tree/$manifest.new" "$tree/$manifest"
  done
  run_capture sh "$tree/scripts/install/fno.sh"
  if [ "$RC" -ne 0 ]; then
    miss "install" "fno.sh rc=$RC: $(printf '%s' "$OUT" | tail -2 | tr '\n' ' ')"
    return 0
  fi
  shared_smoke "$HOME/.local/bin"
  run_capture "$HOME/.local/bin/fno" --version
  if [ "$RC" -eq 0 ] && printf '%s' "$OUT" | grep -q "$version"; then
    pass "nightly-version" "the nightly tree install reports the nightly version ($version)"
  else
    miss "nightly-version" "expected $version from the nightly tree install, got rc=$RC: $(printf '%s' "$OUT" | tail -1)"
  fi
}

row_clone_setup() {
  assert_clean_machine
  if ! curl -fsIL -o /dev/null "https://github.com/fnodotdev/fno/releases/latest/download/fno-agent-linux-x64.tar.gz"; then
    pass "release" "no stable release published (internal-v* only); setup installs the latest stable, row skipped"
    return 0
  fi
  local clone="$BASE/clone"
  copy_tree_to_scratch "$clone"
  cd "$clone"
  run_capture bash scripts/setup.sh
  if [ "$RC" -ne 0 ]; then
    miss "setup" "scripts/setup.sh rc=$RC: $(printf '%s' "$OUT" | tail -2 | tr '\n' ' ')"
    return 0
  fi
  shared_smoke "$HOME/.local/bin"
}

# setup-scratch-home: the setup command's three report modes plus the wizard's
# unattended refusal, scored on the fresh HOME the harness already scrubbed
# to. The binary is built from THIS tree, not a published release: the wizard
# command ships in no release yet, so the PyPI and script channels cannot serve
# this row.
row_setup_scratch_home() {
  assert_clean_machine
  local tree="$BASE/tree"
  copy_tree_to_scratch "$tree"
  if [ -n "$RUNNER_CARGO_BIN" ]; then
    # The image's rustup proxies live here; RUSTUP_HOME stays at its default.
    # Some images ship rustup with no default toolchain; pick one.
    export PATH="$RUNNER_CARGO_BIN:$PATH"
    rustup show active-toolchain >/dev/null 2>&1 || rustup default stable
  else
    # No rust on the image: install a private minimal toolchain.
    export RUSTUP_HOME="$BASE/rustup"
    export CARGO_HOME="$BASE/cargo-home"
    run_capture sh -c 'curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --no-modify-path'
    if [ "$RC" -ne 0 ] || [ ! -x "$CARGO_HOME/bin/cargo" ]; then
      miss "rustup" "rustup install rc=$RC: $(printf '%s' "$OUT" | tail -1)"
      return 0
    fi
    export PATH="$CARGO_HOME/bin:$PATH"
  fi
  # Fresh CARGO_HOME for the preinstalled branch too, so the build lands in
  # scratch instead of the image's own store.
  export CARGO_HOME="$BASE/cargo-home"
  mkdir -p "$CARGO_HOME"
  # The row proves the wizard's behavior, not build speed. A cold macOS
  # release build of the full runtime outgrew even the 1800s bound, so this
  # installs the debug profile; on 2026-12-17 the debug install itself
  # outgrew 1800s on slow runners (two runs on this repo, one on another
  # PR, all killed mid-compile at exactly the bound), so the bound is 2700s
  # and the 75m job ceiling holds the proofs.
  run_capture_bounded 2700 cargo install --debug --path "$tree/crates/fno"
  if [ "$RC" -ne 0 ] || [ ! -x "$CARGO_HOME/bin/fno" ]; then
    miss "cargo-install" "rc=$RC: $(printf '%s' "$OUT" | tail -2 | tr '\n' ' ')"
    return 0
  fi
  local fno="$CARGO_HOME/bin/fno"
  cd "$BASE/work"

  # 1. Dry run: the JSON report prints, and the scratch HOME stays untouched.
  run_capture "$fno" config setup run --dry-run --json
  if [ "$RC" -ne 0 ]; then
    miss "dry-run" "rc=$RC: $(printf '%s' "$OUT" | tail -1)"
  else
    printf '%s\n' "$OUT"
    if printf '%s' "$OUT" | python3 -c '
import json, sys
rep = json.load(sys.stdin)
missing = [k for k in ("proposed", "verified", "rows", "next_action") if k not in rep]
if missing:
    sys.exit("missing fields: %s" % ", ".join(missing))
'; then
      pass "dry-run" "the dry-run report carries the contract fields"
    else
      miss "dry-run" "the dry-run report is not valid JSON with the contract fields"
    fi
    for f in config.toml sidecar/setup-profile.toml sidecar/setup-done; do
      if [ -e "$HOME/.fno/$f" ]; then
        miss "dry-run-write" "--dry-run wrote $HOME/.fno/$f"
      fi
    done
  fi

  # 2. Batch apply: exits 0 under --json, proposes the approve steps, and
  # never loads a launchd agent by itself.
  run_capture "$fno" config setup run --yes --json
  if [ "$RC" -ne 0 ]; then
    miss "apply" "rc=$RC: $(printf '%s' "$OUT" | tail -1)"
  else
    printf '%s\n' "$OUT"
    if printf '%s' "$OUT" | python3 -c '
import json, sys
rep = json.load(sys.stdin)
if not rep.get("proposed"):
    sys.exit("the batch apply proposed nothing")
'; then
      pass "apply" "the batch apply proposed its approve steps"
    else
      miss "apply" "the --yes report proposed nothing"
    fi
  fi
  if [ "$(uname -s)" = "Darwin" ]; then
    run_capture launchctl list
    case "$OUT" in
      *sh.fno*) miss "launchagents" "an sh.fno agent loaded under --yes" ;;
      *) pass "launchagents" "no sh.fno agent loaded under --yes" ;;
    esac
  fi

  # 3. Drift check: on a just-applied machine it reads 0 (clean) or 1 (drift
  # rows); any other code is a crash.
  run_capture "$fno" config setup run --check --json
  if [ "$RC" -ne 0 ] && [ "$RC" -ne 1 ]; then
    miss "check" "rc=$RC: $(printf '%s' "$OUT" | tail -1)"
  else
    printf '%s\n' "$OUT"
    if printf '%s' "$OUT" | python3 -c 'import json, sys; json.load(sys.stdin)'; then
      pass "check" "the drift check reports valid JSON at exit $RC"
    else
      miss "check" "the --check report is not valid JSON"
    fi
  fi

  # 4. The wizard refuses an unattended stdin: exit 2 with the refusal line.
  run_capture sh -c '"$1" do wizard </dev/null' sh "$fno"
  printf '%s\n' "$OUT"
  if [ "$RC" -ne 2 ]; then
    miss "wizard" "rc=$RC, want 2"
  elif ! printf '%s' "$OUT" | grep -qF "Setup needs a terminal where a person types."; then
    miss "wizard" "exit 2 but the refusal line is missing"
  else
    pass "wizard" "unattended stdin is refused with exit 2 and the refusal line"
  fi

  # 5. Linux has no launchd: forcing the service step lands a needs_human row.
  if [ "$(uname -s)" != "Darwin" ]; then
    run_capture "$fno" config setup run --yes --json --only pr-watcher
    if [ "$RC" -ne 0 ]; then
      miss "linux-service" "rc=$RC: $(printf '%s' "$OUT" | tail -1)"
    else
      printf '%s\n' "$OUT"
      if printf '%s' "$OUT" | python3 -c '
import json, sys
rep = json.load(sys.stdin)
rows = rep.get("rows", [])
hit = [r for r in rows if r.get("list") == "needs_human" and r.get("code") == "service_platform"]
if not hit:
    sys.exit("no needs_human service_platform row among %d rows" % len(rows))
'; then
        pass "linux-service" "the forced service step reports needs_human service_platform"
      else
        miss "linux-service" "the forced service step is not needs_human service_platform"
      fi
    fi
  fi
}

# --- uninstall and reinstall -------------------------------------------------
# With UNINSTALL_SMOKE_TARBALL set, that build stands in for the stable one.
install_stable() {
  if [ -n "${UNINSTALL_SMOKE_TARBALL:-}" ]; then
    run_capture env FNO_INSTALL_TARBALL="$UNINSTALL_SMOKE_TARBALL" sh "$REPO_ROOT/scripts/install/fno.sh"
  else
    run_capture sh -c 'curl -fsSL -H x-fno-probe:1 https://fno.sh | sh'
  fi
  if [ "$RC" -ne 0 ]; then
    miss "$1" "curl | sh rc=$RC: $(printf '%s' "$OUT" | tail -2 | tr '\n' ' ')"
    return 1
  fi
  pass "$1" "fno $(version_field package) at crates $(version_field crates_rev)"
}

version_field() {
  fno version --json 2>/dev/null | jq -r --arg k "$1" '.[$k] // empty'
}

plugin_version() {
  claude plugin list --json 2>/dev/null | jq -r '.[] | select(.id == "fno@fno") | .version'
}

# add_item <check> <title>: mint one backlog node; its id lands in ITEM.
add_item() {
  run_capture fno backlog idea "$2" --audience internal --why "uninstall probe" --done-means "$2 reads back" --no-epic "An isolated probe item" --difficulty low --separate --json
  ITEM="$(printf '%s\n' "$OUT" | sed -n -E 's/.*"id"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' | head -n 1)"
  if [ "$RC" -eq 0 ] && [ -n "$ITEM" ]; then
    pass "$1" "added $ITEM"
  else
    miss "$1" "rc=$RC out: $(printf '%s' "$OUT" | tail -3 | tr '\n' ' ')"
    return 1
  fi
}

# read_item <check> <id> <title>
read_item() {
  run_capture fno backlog get "$2"
  if [ "$RC" -eq 0 ] && printf '%s' "$OUT" | grep -qF "$3"; then
    pass "$1" "$2 reads back"
  else
    miss "$1" "$2 rc=$RC out: $(printf '%s' "$OUT" | tail -3 | tr '\n' ' ')"
  fi
}

wait_until() {
  local tries=30
  while [ "$tries" -gt 0 ]; do
    tries=$((tries - 1))
    "$@" >/dev/null 2>&1 && return 0
    sleep 1
  done
  return 1
}
mux_up() { [ -S "$HOME/.fno/mux/smoke.sock" ]; }
daemon_up() { pgrep -f "agent internal runtime daemon --home $HOME/"; }

# Every file outside the state folder with its checksum, plus the binaries.
# Homebrew fills its own cache when uninstall asks it about a formula.
home_listing() {
  (cd "$HOME" && find . \( -path ./.fno -o -path ./Library/Caches/Homebrew \) -prune -o -type f -exec cksum {} + && find .fno/install/bin | sort)
}

# The published 0.0.22 leaves three things behind: claude's copy of the
# plugin, the cache folder and the law-upkeep agent. Those three alone are
# excused, for that one release. KNOWN_FAULTS is set only while it is the
# build under test, so a later release and every other check stay strict.
KNOWN_FAULTS=""
known_or_miss() {
  if [ -n "$KNOWN_FAULTS" ]; then
    printf 'KNOWN[%s] in 0.0.22: %s\n' "$1" "$2"
  else
    miss "$1" "$2"
  fi
}

# uninstall_and_check <check prefix>: uninstall, then look for leftovers with
# no help from fno's own report.
uninstall_and_check() {
  local left procs loaded
  run_capture fno uninstall --yes
  printf '%s\n' "$OUT"
  left="$(printf '%s\n' "$OUT" | sed -n '/still present/,$p' | grep '^  - ' | grep -v "plugin cache remains: $HOME/.claude/plugins/cache/fno$")"
  if [ "$RC" -eq 0 ]; then
    pass "$1-exit" "uninstall reports nothing left"
  elif [ "$RC" -eq 1 ] && [ -z "$left" ] && ! printf '%s' "$OUT" | grep -q 'FAILED'; then
    known_or_miss "$1-exit" "rc=1 for the plugin copy alone"
  else
    miss "$1-exit" "rc=$RC"
  fi
  hash -r
  if [ ! -e "$HOME/.claude/plugins/cache/fno" ]; then
    pass "$1-plugin-files" "claude's copy of the plugin is gone"
  else
    known_or_miss "$1-plugin-files" "$HOME/.claude/plugins/cache/fno is left"
  fi
  if [ ! -e "$HOME/.cache/fno" ] && [ ! -e "$HOME/Library/Caches/fno" ]; then
    pass "$1-cache" "the cache folder is gone"
  else
    known_or_miss "$1-cache" "left: $(find "$HOME/.cache/fno" "$HOME/Library/Caches/fno" -maxdepth 1 2>/dev/null | tr '\n' ' ')"
  fi
  loaded="$([ "$(uname -s)" != Darwin ] || launchctl list | grep 'sh\.fno')"
  if [ -z "$loaded" ]; then
    pass "$1-launchd" "no launchd agent is loaded"
  elif [ -z "$(printf '%s\n' "$loaded" | grep -v 'sh\.fno\.law-upkeep\.')" ]; then
    known_or_miss "$1-launchd" "loaded: $loaded"
  else
    miss "$1-launchd" "loaded: $(printf '%s' "$loaded" | tr '\n' ' ')"
  fi
  # The logs folder is state: uninstall names it as kept.
  left="$(find "$HOME" \( -path "$HOME/.fno" -o -path "$HOME/.local/state/fno" -o -path "$HOME/.claude/plugins/cache" -o -path "$HOME/.cache/fno" -o -path "$HOME/Library/Caches/fno" \) -prune -o \( -iname '*fno*' -o -iname '*footnote*' \) -print -prune
    find "$HOME/.fno/install/bin" -type f 2>/dev/null
    command -v fno fno-agent
    grep -liE 'fno|footnote' "$HOME"/.claude/settings.json "$HOME"/.claude/plugins/installed_plugins.json \
      "$HOME"/.claude/plugins/known_marketplaces.json 2>/dev/null)"
  if [ -z "$left" ]; then
    pass "$1-files" "nothing else named fno outside the state folder"
  else
    miss "$1-files" "left behind: $(printf '%s' "$left" | tr '\n' ' ')"
  fi
  procs="$(pgrep -fl "$HOME/.fno/|fno mux server|agent internal runtime daemon")"
  if [ -z "$procs" ]; then
    pass "$1-processes" "no fno process is running"
  else
    miss "$1-processes" "still running: $(printf '%s' "$procs" | tr '\n' ' ')"
  fi
  if [ -d "$HOME/.fno/db" ]; then
    pass "$1-state" "the state folder stayed"
  else
    miss "$1-state" "$HOME/.fno/db is gone"
  fi
}

# The newest stable goes on, comes off and goes on again: the backlog and the
# plugin version survive, and nothing else named fno stays behind. Then a
# newer main build writes to the same backlog and the stable reads it.
row_uninstall_reinstall() {
  assert_clean_machine
  install_cli_via_npm @anthropic-ai/claude-code || return 0
  git config --global url."https://github.com/".insteadOf "git@github.com:"
  export PATH="$HOME/.local/bin:$PATH"
  cd "$BASE/work" || return 0
  git init -q

  local stable plugin first second before
  install_stable "install" || return 0
  stable="$(version_field crates_rev)"
  if [ -z "${UNINSTALL_SMOKE_TARBALL:-}" ] && [ "$(version_field package)" = 0.0.22 ]; then
    KNOWN_FAULTS=1
  fi
  plugin="$(plugin_version)"
  # An unreleased build has no plugin release of its own to match.
  if [ -n "$plugin" ] && { [ -n "${UNINSTALL_SMOKE_TARBALL:-}" ] || [ "$plugin" = "$(version_field package)" ]; }; then
    pass "plugin" "fno@fno $plugin, CLI $(version_field package)"
  else
    miss "plugin" "fno@fno '$plugin', CLI '$(version_field package)'"
  fi
  add_item "item" "written by the first install" || return 0
  first="$ITEM"

  before="$(home_listing)"
  run_capture fno uninstall --dry-run
  printf '%s\n' "$OUT"
  if [ "$RC" -eq 0 ] && [ "$before" = "$(home_listing)" ]; then
    pass "dry-run" "the dry run changed nothing"
  else
    miss "dry-run" "rc=$RC: $(diff <(printf '%s\n' "$before") <(home_listing) | head -5 | tr '\n' ' ')"
  fi

  # Give uninstall something to stop, and on macOS a launchd agent to unload.
  fno mux server --server smoke >"$BASE/mux.log" 2>&1 &
  fno agent internal runtime daemon --home "$HOME/.fno/agents" >"$BASE/daemon.log" 2>&1 &
  if wait_until mux_up; then pass "mux-up" "a mux server is live"; else miss "mux-up" "$(tail -3 "$BASE/mux.log" | tr '\n' ' ')"; fi
  if wait_until daemon_up; then pass "daemon-up" "the daemon is live"; else miss "daemon-up" "$(tail -3 "$BASE/daemon.log" | tr '\n' ' ')"; fi
  if [ "$(uname -s)" = Darwin ]; then
    fno backlog groom --install-agent >"$BASE/groom.log" 2>&1
    fno inbox decisions upkeep install >"$BASE/upkeep.log" 2>&1
    if launchctl list | grep -q 'sh\.fno\.groom' && launchctl list | grep -q 'sh\.fno\.law-upkeep'; then
      pass "launchd-up" "two launchd agents are loaded"
    else
      miss "launchd-up" "$(tail -2 "$BASE/groom.log" "$BASE/upkeep.log" | tr '\n' ' ')"
    fi
    if [ -n "${UNINSTALL_SMOKE_TARBALL:-}" ]; then
      # Builds up to 0.0.22 put this plist under the agents home.
      mkdir -p "$HOME/.fno/agents/Library/LaunchAgents"
      if mv "$HOME/Library/LaunchAgents/sh.fno.law-upkeep.plist" "$HOME/.fno/agents/Library/LaunchAgents/"; then
        pass "launchd-place" "the plist was in the user's LaunchAgents"
      else
        miss "launchd-place" "the plist is not in the user's LaunchAgents"
      fi
    fi
    run_capture fno uninstall --dry-run
    if printf '%s' "$OUT" | grep -q 'launchd agent sh.fno.groom'; then
      pass "groom-listed" "the dry run lists the groom agent"
    else
      miss "groom-listed" "the dry run does not list the groom agent"
    fi
    if printf '%s' "$OUT" | grep -q 'launchd agent sh.fno.law-upkeep'; then
      pass "upkeep-listed" "the dry run lists the law-upkeep agent"
    else
      known_or_miss "upkeep-listed" "the dry run does not list the law-upkeep agent"
    fi
  fi

  uninstall_and_check "uninstall"
  KNOWN_FAULTS=""
  install_stable "reinstall" || return 0
  if [ "$(version_field crates_rev)" = "$stable" ] && [ "$(plugin_version)" = "$plugin" ]; then
    pass "reinstall-versions" "the same CLI and plugin are back"
  else
    printf '%s\n' "$OUT"
    miss "reinstall-versions" "CLI $(version_field crates_rev), was $stable; plugin '$(plugin_version)', was '$plugin'"
  fi
  read_item "item-kept" "$first" "written by the first install"
  [ -z "${UNINSTALL_SMOKE_TARBALL:-}" ] || return 0

  local plat rev base_url="https://github.com/fnodotdev/fno/releases/download/bin-cache"
  plat="$(bash -c "source '$REPO_ROOT/scripts/release/plugin-version.sh' && plugin_tarball_platform \"\$(uname -s)\" \"\$(uname -m)\"")"
  rev="$(curl -fsSL "$base_url/fno-bin-latest.txt" | awk -v p="$plat" '$2 == p { print $1 }')"
  if [ -z "$rev" ]; then
    miss "main-build" "no newest main build named for '$plat'"
    return 0
  fi
  # The installer checks the sha256 file beside the tarball.
  run_capture sh -c "curl -fsSL -H x-fno-probe:1 https://fno.sh | FNO_INSTALL_TARBALL='$base_url/fno-bin-$rev-$plat.tar.gz' sh"
  if [ "$RC" -eq 0 ] && [ "$(version_field crates_rev)" = "$rev" ] && [ "$rev" != "$stable" ]; then
    pass "main-build" "main build $rev is installed"
  else
    miss "main-build" "rc=$RC, wanted $rev, got $(version_field crates_rev): $(printf '%s' "$OUT" | tail -2 | tr '\n' ' ')"
    return 0
  fi
  add_item "main-item" "written by the newer build" || return 0
  second="$ITEM"

  uninstall_and_check "main-uninstall"
  install_stable "stable-again" || return 0
  read_item "older-reads-first" "$first" "written by the first install"
  read_item "older-reads-newer" "$second" "written by the newer build"
  add_item "older-writes" "written after the return to stable" || return 0
  read_item "older-writes-back" "$ITEM" "written after the return to stable"
}

row_readme_commands() {
  run_capture bash "$REPO_ROOT/scripts/ci/check-readme-install-commands.sh"
  if [ "$RC" -eq 0 ]; then
    pass "readme" "every advertised install command is proven by a pass row"
  else
    miss "readme" "unproven README install commands: $(printf '%s' "$OUT" | tail -4 | tr '\n' ' ')"
  fi
}

run_row() {
  case "$ROW_KEY" in
    claude-marketplace)    row_claude_marketplace ;;
    claude-plugin-session) row_claude_plugin_session ;;
    codex-plugin-session)  row_codex_plugin_session ;;
    fno-sh-served)         row_fno_sh_served ;;
    fno-sh-head)           row_fno_sh_head ;;
    fno-update-released)   row_fno_update_released ;;
    fno-sh-nightly)        row_fno_sh_nightly ;;
    fno-sh-fresh)          row_fno_sh_fresh ;;
    install-sh-alias)      row_install_sh_alias ;;
    brew)                  row_brew ;;
    cargo)                 row_cargo ;;
    skills-sh)             row_skills_sh ;;
    clone-setup)           row_clone_setup ;;
    setup-scratch-home)    row_setup_scratch_home ;;
    uninstall-reinstall)   row_uninstall_reinstall ;;
    readme-commands)       row_readme_commands ;;
    *)
      printf 'FAIL[row] unknown row id: %s\n' "$ROW"
      exit 3
      ;;
  esac
  [ "$fail" -ne 0 ] && return 1
  return 0
}

# The row runs under a watchdog: an install that blocks forever must score as
# a hang (exit 43, which the workflow refuses to read as an expected fail),
# never as an honest channel failure. 60m: above the cargo install's 2700s
# bound with room for the post-install proofs, and under the job's 75m
# ceiling so the script still scores the hang itself.
run_row &
row_pid=$!
watched=0
while kill -0 "$row_pid" 2>/dev/null; do
  if [ "$watched" -ge 3600 ]; then
    kill "$row_pid" 2>/dev/null
    printf 'FAIL[row] row exceeded the 2400s bound; scoring as a hang, not an honest fail\n'
    exit 43
  fi
  sleep 5
  watched=$((watched + 5))
done
wait "$row_pid"; rc=$?

echo "---"
if [ "$rc" -ne 0 ]; then
  echo "channel matrix row $ROW: FAILED"
  exit "$rc"
fi
echo "channel matrix row $ROW: passed"
exit 0
