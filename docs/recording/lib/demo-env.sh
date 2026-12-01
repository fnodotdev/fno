# demo-env.sh: the throwaway demo world every recording runs against.
#
# Sourced by each lesson script under docs/recording/lessons/, never executed.
# It builds one temp state root, points every fno process at it through
# FNO_CONFIG and HOME, strips this session's identity so nothing real leaks
# onto the cast, and tears the world down by the pids it tracked. No pattern
# sweeps: only pids this rig started.
#
# The world follows the pattern scripts/ops/mux-demo-snapshot.sh already
# proved for public doc frames: own config, own graph, shimmed harnesses,
# no live-system fact. Every command a lesson runs is executed for real
# inside this world; the cast is captured output, never written transcript.
#
# No emdashes anywhere in this tree: house rule for every file.

# Path anchors. bash 3.2 (stock macOS): no associative arrays, and every
# array read under set -u carries the ${ARR[@]+...} guard.
DEMO_LIB_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
# lib -> recording -> docs -> repo root.
DEMO_REPO_ROOT="$(cd "$DEMO_LIB_DIR/../../.." && pwd -P)"
FNO="${FNO_BIN:-fno}"
DEMO_WORLD=""
DEMO_PIDS=()
DEMO_IDS=()

# The world root lives under /tmp, not TMPDIR: a socket path must stay
# under 104 bytes on macOS, and pwd -P resolves /private/tmp so HOME
# matches the real path.
demo_world_init() { # demo_world_init <lesson-tag>
  local tag="$1"
  # Strip before anything in this tree resolves config or identity.
  demo_strip_identity_env
  DEMO_WORLD="$(cd "$(mktemp -d "/tmp/fno-rec-${tag}.XXXXXX")" && pwd -P)"
  mkdir -p "$DEMO_WORLD/.fno" "$DEMO_WORLD/code/checkout" "$DEMO_WORLD/mux"
  # One config, two spellings: FNO_CONFIG names it for every reader that
  # honors the override, and the copy at $HOME/.fno/config.toml covers the
  # readers that resolve HOME first. state_dir moves the graph, the ledger
  # and the mail bus in one line; id_prefix mints demo-1a2b ids so nothing
  # shaped like a real node id ever lands on a cast.
  {
    printf 'schema_version = 1\n'
    printf 'state_dir = "%s"\n' "$DEMO_WORLD/.fno"
    printf '[backlog]\n'
    printf 'id_prefix = "demo"\n'
  } >"$DEMO_WORLD/config.toml"
  cp "$DEMO_WORLD/config.toml" "$DEMO_WORLD/.fno/config.toml"
  export FNO_CONFIG="$DEMO_WORLD/config.toml"
  export HOME="$DEMO_WORLD"
  export FNO_AGENT_HOME="$DEMO_WORLD/.fno/agents"
  export FNO_MUX_DIR="$DEMO_WORLD/mux"
  export FNO_CLAIMS_ROOT="$DEMO_WORLD/claimroot"
  mkdir -p "$FNO_CLAIMS_ROOT/.fno/claims"
  # The claims legacy lock takes a filesystem root; a fresh root carries
  # the migration tombstone as a file where the lock needs a directory.
  # The first backlog command publishes the same tombstone, so pre-empt it.
  if [ -f "$FNO_CLAIMS_ROOT/.fno/claims" ]; then
    rm -f "$FNO_CLAIMS_ROOT/.fno/claims"
    mkdir -p "$FNO_CLAIMS_ROOT/.fno/claims"
  fi
  # No canonical identity stamp: a stamp the ancestry cannot prove falls
  # to the ambiguity refusal (measured 2026-11-30 against the deployed
  # binary), and the world reads honestly as a bare shell.
  demo_arm_cleanup
  cd "$DEMO_WORLD/code/checkout"
  # A repo, so worktree lessons and any status line name a branch.
  git init -q -b main
  printf '# demo checkout\n\nA throwaway repo the recordings run against.\n' >README.md
  git add README.md
  git -c user.name=demo -c user.email=demo@example.invalid -c commit.gpgsign=false \
    commit -q -m "demo checkout"
}

# Everything that could name a real session, a real route or a real
# telemetry sink leaves the lesson's env: every inherited FNO_* variable
# (routing, OTL headers, telemetry tokens, mux client latches), the full
# AMBIENT_IDENTITY_FAMILIES table (crates/fno-agent/src/runtime/claims.rs),
# and the Rex terminal markers. A harness identity in the env would join
# the demo store as that real session; a route or telemetry endpoint in
# the env would leak the recording machine onto the cast. The world sets
# its own FNO_* exports after this runs.
demo_strip_identity_env() {
  local name
  while IFS='=' read -r name _; do
    case "$name" in
      FNO_*) unset "$name" 2>/dev/null || true ;;
    esac
  done < <(env)
  unset CODEX_THREAD_ID CODEX_SESSION_ID CODEX_CI \
    CODEX_INTERNAL_ORIGINATOR_OVERRIDE CODEX_SHELL \
    CODEX_COMPANION_SESSION_ID CODEX_COMPANION_TRANSCRIPT_PATH \
    CLAUDE_CODE_SESSION_ID CLAUDE_SESSION_ID CLAUDECODE \
    CLAUDECODE_SESSION_ID GEMINI_SESSION_ID OPENCODE_SESSION_ID \
    PI_SESSION_ID PI_SESSION_FILE HERMES_SESSION_ID TARGET_SESSION_ID \
    REX_SERVER REX_SESSION REX_BLOCK 2>/dev/null || true
}

demo_track() { # demo_track <pid>
  DEMO_PIDS+=("$1")
}

demo_world_teardown() {
  local p pids
  for p in "${DEMO_PIDS[@]+"${DEMO_PIDS[@]}"}"; do
    kill -TERM "$p" 2>/dev/null || true
  done
  # Pane workers and their shells name the world's unique path, and the
  # tracked pids do not reach everything the mux adopted. The path carries
  # a random suffix minted for this world alone, so the argv match cannot
  # land on a process another session started: this is precise
  # attribution, not a name sweep.
  pids="$(pgrep -f -- "$DEMO_WORLD/" 2>/dev/null || true)"
  if [ -n "$pids" ]; then
    kill -TERM $pids 2>/dev/null || true
    sleep 1
    pids="$(pgrep -f -- "$DEMO_WORLD/" 2>/dev/null || true)"
  fi
  if [ -n "$pids" ]; then
    # Anything that outlived two TERM rounds is named, never swept again:
    # the root stays on disk for inspection and the failure is loud.
    echo "demo-env: processes of this world outlived teardown; root kept:" >&2
    pgrep -fl -- "$DEMO_WORLD/" >&2 || true
    DEMO_WORLD=""
    return 1
  fi
  [ -n "$DEMO_WORLD" ] && rm -rf "$DEMO_WORLD"
}

demo_arm_cleanup() {
  trap demo_world_teardown EXIT
  # bash runs the EXIT trap only on a normal exit; route kill signals
  # through exit so teardown always runs.
  trap 'exit 130' INT
  trap 'exit 143' TERM
  trap 'exit 129' HUP
}

# --- seed helpers: state built before the cast starts -----------------------

demo_seed_idea() { # demo_seed_idea <seed> <priority> <title>
  local id
  id="$(FNO_DEMO_ID_SEED="$1" "$FNO" backlog idea "$3" -p "$2" \
    --audience internal --why "recording demo seeds its board" \
    --done-means "demo node exists" --difficulty medium 2>/dev/null \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')"
  DEMO_IDS+=("$id")
  printf '%s' "$id"
}

# --- beat helpers: what the viewer sees -------------------------------------

DEMO_WAIT=0.45

demo_type() { # demo_type <line>: the prompt, then the command, char by char
  local text="$1" i
  printf '\033[1m$\033[0m '
  for ((i = 0; i < ${#text}; i++)); do
    printf '%s' "${text:i:1}"
    sleep 0.012
  done
  printf '\n'
  sleep 0.3
}

demo_beat() { # demo_beat <command>: type it, run it for real, let output land
  demo_type "$1"
  eval "$1"
  local rc=$?
  sleep "$DEMO_WAIT"
  return $rc
}

demo_run() { # demo_run <var> <command>: run a beat and capture its output,
  # so a later beat can use what the earlier one printed. The capture is
  # the command's own real output, not a script constant.
  local var="$1" cmd="$2"
  demo_type "$cmd"
  eval "$cmd" 2>&1 | tee "$DEMO_WORLD/last-output.txt"
  local rc=$?
  sleep "$DEMO_WAIT"
  printf -v "$var" '%s' "$(cat "$DEMO_WORLD/last-output.txt")"
  return $rc
}

demo_extract_id() { # demo_extract_id <captured-output>: the minted node id
  # from a command's mixed output. The JSON object rides after human lines
  # (the prior-work search, the audience echo), so the decoder starts at
  # the first brace and ignores whatever trails it.
  python3 -c '
import json, sys
s = sys.stdin.read()
obj, _ = json.JSONDecoder().raw_decode(s[s.index("{"):])
print(obj["id"])
' <<<"$1"
}

demo_note() { # demo_note <line>: a dim caption. A cast has no voice track;
  # these captions are its narration.
  printf '\033[2m%s\033[0m\n' "$1"
  sleep 0.8
}

demo_type_keys() { # demo_type_keys <pane> <text>: type into a pane. The
  # typed line renders the command in its $'...' form; the send runs with
  # the text as a real argument, so newlines arrive as newlines.
  local pane="$1" text="$2"
  demo_type "fno mux pane send $pane --server demo --raw --text \$'$text'"
  fno mux pane send "$pane" --server demo --raw --text "$text"
  sleep "$DEMO_WAIT"
}

demo_title() { # demo_title <lesson tag> <one line>
  printf '\033[2m%s - %s\033[0m\n\n' "$1" "$2"
  sleep 0.6
}
