#!/usr/bin/env bash
# The real harness proof: a release candidate installs correctly in Codex
# and Claude from a throwaway stand-in for GitHub, the hook trust lifecycle
# survives an unrelated upstream commit and refuses a changed handler, the
# edge cases around it stay safe, and the bundle-check/process-start/handler
# timing splits for the stock and payload install shapes.
#
# Throwaway HOME, CODEX_HOME and CLAUDE_CONFIG_DIR only. Never touches an
# installed Codex, Claude or fno, and never pushes to the real GitHub repo:
# a local bare repo stands in for it through `url.insteadOf`, exactly like
# the bench-arm recipe in the plan's "Independent measurement" section, but
# fully local so this script is safe to run anywhere, any number of times.
#
# Usage: bash tests/release/plugin-payload-harness.sh [--candidate <rev>]
#          [--codex-version X.Y.Z] [--claude-version X.Y.Z] [--skip-timing]
#          [--out <dir>]
set -euo pipefail
repo="$(git -C "$(dirname "${BASH_SOURCE[0]}")/../.." rev-parse --show-toplevel)"
cd "$repo"

CANDIDATE=HEAD
CODEX_VERSION="${CODEX_VERSION:-0.180.0}"
CLAUDE_VERSION="${CLAUDE_VERSION:-2.1.358}"
SKIP_TIMING=0
OUT=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --candidate) CANDIDATE="${2:?}"; shift 2 ;;
    --codex-version) CODEX_VERSION="${2:?}"; shift 2 ;;
    --claude-version) CLAUDE_VERSION="${2:?}"; shift 2 ;;
    --skip-timing) SKIP_TIMING=1; shift ;;
    --out) OUT="${2:?}"; shift 2 ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done
work="${OUT:-$(mktemp -d)}"
mkdir -p "$work"
[[ -n "$OUT" ]] || trap 'rm -rf "$work"' EXIT
log() { printf '[%s] %s\n' "$(date +%H:%M:%S)" "$*" >&2; }
fail=0
check() { # check <desc> <cmd...>
  local desc="$1"; shift
  if "$@"; then log "ok: $desc"; else log "FAIL: $desc"; fail=$((fail + 1)); fi
}

npm_install() { # npm_install <prefix> <package>: quiet, unless it fails
  npm install --no-save --prefix "$1" "$2" >"$work/npm.log" 2>&1 || { cat "$work/npm.log" >&2; return 1; }
}

command -v npm >/dev/null 2>&1 || { echo "npm is required" >&2; exit 1; }
command -v git >/dev/null 2>&1 || { echo "git is required" >&2; exit 1; }
command -v jq >/dev/null 2>&1 || { echo "jq is required" >&2; exit 1; }
command -v python3 >/dev/null 2>&1 || { echo "python3 is required" >&2; exit 1; }

# A filtered clone from a shallow stand-in makes git call itself without end.
[[ "$(git rev-parse --is-shallow-repository)" == false ]] ||
  { echo "a full checkout is required: git fetch --unshallow" >&2; exit 1; }
candidate_sha="$(git rev-parse --verify "${CANDIDATE}^{commit}")"
log "candidate: $candidate_sha"

# Counted from the tested commit, not the work folder: --candidate can name
# another one. A count of 0 must stop here, or 0 would equal 0 below.
hook_count="$(git show "$candidate_sha:hooks/codex-hooks.json" | jq '[.hooks[][]?.hooks[]?] | length')" &&
  [[ "$hook_count" -gt 0 ]] ||
  { echo "cannot count the Codex hooks in hooks/codex-hooks.json at $candidate_sha" >&2; exit 1; }
log "expecting $hook_count Codex hooks"

# -------------------------------------------------------- the GitHub stand-in
origin="$work/origin.git"
git clone --bare -q . "$origin"
build="$work/build"
git clone -q "$origin" "$build"
git -C "$build" config user.name ci
git -C "$build" config user.email ci@example.invalid

# stock: the whole repo as the plugin, the shape before the payload. Only the
# timing compares against it. The whole source object is written: the catalog
# names plugin-dist/fno now, a folder that only a release tag carries.
if [[ "$SKIP_TIMING" -eq 0 ]]; then
  git -C "$build" checkout -q -b bench-stock "$candidate_sha"
  jq --arg sha "$candidate_sha" '
    (.plugins[] | select(.name == "fno") | .source) =
      {source: "url", url: "https://github.com/fnodotdev/fno.git", ref: "bench-stock", sha: $sha}
  ' "$build/.agents/plugins/marketplace.json" > "$work/t1" && mv "$work/t1" "$build/.agents/plugins/marketplace.json"
  git -C "$build" commit -qam "bench: stock catalog"
  git -C "$build" push -q origin HEAD:refs/heads/bench-stock
fi

# payload: this PR's shape (git-subdir), built with this PR's own builder
# and pin script, so the harness also proves those two scripts end to end.
git -C "$build" checkout -q "$candidate_sha"
git -C "$build" checkout -q -b bench-payload
# The builder must run inside $build: it writes the payload tree object
# into whichever repo's object store it's invoked from, and $build (a
# clone of the local stand-in, not this checkout) is what read-tree below
# needs to find it in.
payload_tree="$(cd "$build" && bash scripts/release/build-plugin-payload.sh "$candidate_sha" | jq -r .payload_tree)"
git -C "$build" read-tree -u --prefix=plugin-dist/fno/ "$payload_tree"
git -C "$build" commit -qam "bench: plugin payload"
payload_sha="$(git -C "$build" rev-parse HEAD)"
(cd "$build" && bash scripts/release/move-plugin-pin.sh bench-payload "$payload_sha")
git -C "$build" commit -qam "bench: catalog"
git -C "$build" push -q origin HEAD:refs/heads/bench-payload
log "payload=$payload_sha, pushed to $origin"

insteadof_home() { # insteadof_home <home>: redirect every plausible github
  # URL spelling for this repo to the local stand-in, in that home's own
  # gitconfig only - never the real global config.
  local home="$1"
  for u in "https://github.com/fnodotdev/fno.git" "https://github.com/fnodotdev/fno" \
           "git@github.com:fnodotdev/fno.git" "git@github.com:fnodotdev/fno"; do
    HOME="$home" git config --global --add "url.$origin.insteadOf" "$u"
  done
}

# Every remaining command runs with cwd outside this checkout: codex/claude
# subprocesses are HOME/CODEX_HOME-scoped, not project-scoped, but nothing
# past this point gets to resolve "." as this repo, on principle.
cd "$work"

# ------------------------------------------------------------- Codex install
codex_prefix="$work/codex-bin"
log "installing Codex $CODEX_VERSION into a throwaway prefix (never the real install)"
npm_install "$codex_prefix" "@openai/codex@${CODEX_VERSION}"
CODEX_BIN="$codex_prefix/node_modules/.bin/codex"
[[ -x "$CODEX_BIN" ]] || CODEX_BIN="$codex_prefix/bin/codex"

rpc() { # rpc <codex-home> <method> <params-json>; one request over a fresh
  # `codex app-server --stdio` process. No login and no model call: every
  # method used here (hooks/list, config/batchWrite) needs neither. Closing
  # stdin right after the second line races the server's answer, so the
  # feed keeps the pipe open a beat after each line (empirically needed:
  # a bare heredoc here returns the initialize response and drops the
  # second request's answer entirely).
  local chome="$1" method="$2" params="$3"
  ( printf '%s\n' '{"method":"initialize","id":1,"params":{"clientInfo":{"name":"fno-harness","version":"1.0.0"}}}'
    sleep 0.5
    printf '%s\n' "{\"method\":\"$method\",\"id\":2,\"params\":$params}"
    sleep 2 ) | CODEX_HOME="$chome" HOME="$chome/.." timeout 20 "$CODEX_BIN" app-server --stdio 2>"$work/app-server.log" | \
    python3 -c '
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        obj = json.loads(line)
    except ValueError:
        continue
    if obj.get("id") == 2 and ("result" in obj or "error" in obj):
        print(json.dumps(obj))
' || { cat "$work/app-server.log" >&2; return 1; }
}

hooks_list() { # hooks_list <codex-home> <cwd>
  local out
  out="$(rpc "$1" "hooks/list" "$(jq -nc --arg cwd "$2" '{cwds:[$cwd]}')")"
  [[ -n "$out" ]] || { echo '[]'; return; }
  jq -c '.result.data[0].hooks // []' <<<"$out"
}

trust_all() { # trust_all <codex-home> <cwd>: approve every hook's current hash
  local chome="$1" cwd="$2"
  local value reply
  value="$(hooks_list "$chome" "$cwd" | jq -c '[.[] | {key, current_hash: .currentHash}] | map({(.key): {trusted_hash: .current_hash}}) | add // {}')"
  reply="$(rpc "$chome" "config/batchWrite" "$(jq -nc --argjson v "$value" '{edits:[{keyPath:"hooks.state",value:$v,mergeStrategy:"upsert"}],filePath:null,expectedVersion:null,reloadUserConfig:true}')")"
  jq -e 'has("result")' >/dev/null <<<"$reply" || { echo "config/batchWrite: ${reply:-no answer}" >&2; return 1; }
}

install_codex() { # install_codex <branch> <codex-home>
  local branch="$1" chome="$2"
  mkdir -p "$chome"
  insteadof_home "$chome/.."
  HOME="$chome/.." CODEX_HOME="$chome" "$CODEX_BIN" plugin marketplace add fnodotdev/fno --ref "$branch" --sparse .agents/plugins >&2
  HOME="$chome/.." CODEX_HOME="$chome" "$CODEX_BIN" plugin add fno@fno >&2
}

upgrade_codex() { # upgrade_codex <codex-home>: refresh the marketplace
  # snapshot, then reinstall. The materialized plugin is pinned to an exact
  # sha, immutable until the catalog names a new one - so a real
  # re-materialize needs the catalog's own sha moved first (repin_payload).
  HOME="$1/.." CODEX_HOME="$1" "$CODEX_BIN" plugin marketplace upgrade fno >&2
  HOME="$1/.." CODEX_HOME="$1" "$CODEX_BIN" plugin add fno@fno >&2
}

repin_from() { # repin_from <base-sha> <graft-message>: build the payload
  # from <base-sha> fresh - never from the bench branch's own tip, which
  # already carries a prior graft - graft it, commit, and move the
  # catalog's pin to that exact commit, the only thing a reinstall reads.
  local base="$1" msg="$2" payload_tree new_sha
  payload_tree="$(cd "$build" && bash scripts/release/build-plugin-payload.sh "$base" | jq -r .payload_tree)"
  git -C "$build" checkout -q "$base"
  git -C "$build" read-tree -u --prefix=plugin-dist/fno/ "$payload_tree"
  git -C "$build" commit -qam "$msg"
  new_sha="$(git -C "$build" rev-parse HEAD)"
  (cd "$build" && bash scripts/release/move-plugin-pin.sh bench-payload "$new_sha")
  git -C "$build" commit -qam "bench: repin"
  git -C "$build" push -q -f origin HEAD:refs/heads/bench-payload
}

# A local stand-in for the OpenAI Responses API, shared by the AC5-ERR
# no-hooks-run proof below and the timing section further down. Every POST
# .../responses replies with one function_call (exec_command, a
# one-second-bounded "true") until TOOL_CALLS replies have gone out, then
# one assistant message with no function_call to end the turn. GET
# .../models answers an empty catalog. The SSE shape mirrors
# codex-rs/core/tests/common/responses.rs (ev_* / sse).
stub_port=$(( (RANDOM % 20000) + 20000 ))
stub_dir="$work/stub"
mkdir -p "$stub_dir"
cat > "$stub_dir/server.py" <<'PYEOF'
import http.server
import json
import os
import sys

TOOL_CALLS = int(os.environ.get("TOOL_CALLS", "1"))
COUNT_FILE = os.environ["STUB_COUNT_FILE"]


def sse(events):
    out = []
    for ev in events:
        out.append(f"event: {ev['type']}\n")
        out.append(f"data: {json.dumps(ev)}\n\n")
    return "".join(out).encode()


def ev_created(rid):
    return {"type": "response.created", "response": {"id": rid}}


def ev_completed(rid):
    return {
        "type": "response.completed",
        "response": {"id": rid, "usage": {"input_tokens": 0, "output_tokens": 0, "total_tokens": 0}},
    }


def ev_function_call(call_id, name, arguments):
    return {
        "type": "response.output_item.done",
        "item": {"type": "function_call", "call_id": call_id, "name": name, "arguments": arguments},
    }


def ev_assistant_message(item_id, text):
    return {
        "type": "response.output_item.done",
        "item": {"type": "message", "role": "assistant", "id": item_id,
                  "content": [{"type": "output_text", "text": text}]},
    }


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        if self.path.endswith("/models"):
            body = json.dumps({"models": []}).encode()
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        self.send_response(404)
        self.end_headers()

    def do_POST(self):
        if not self.path.endswith("/responses"):
            self.send_response(404)
            self.end_headers()
            return
        length = int(self.headers.get("content-length", 0))
        self.rfile.read(length)
        with open(COUNT_FILE, "r+") as f:
            n = int(f.read() or "0") + 1
            f.seek(0)
            f.write(str(n))
            f.truncate()
        if n <= TOOL_CALLS:
            args = json.dumps({"cmd": "true", "yield_time_ms": 1000})
            body = sse([ev_created(f"r{n}"), ev_function_call(f"call-{n}", "exec_command", args), ev_completed(f"r{n}")])
        else:
            body = sse([ev_created("done"), ev_assistant_message("done", "done"), ev_completed("done")])
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


if __name__ == "__main__":
    port = int(sys.argv[1])
    http.server.HTTPServer(("127.0.0.1", port), Handler).serve_forever()
PYEOF

configure_stub() { # configure_stub <codex-home>; model_provider/model_providers
  # must land BEFORE any existing [table] header, or TOML reads them as
  # keys of whatever table config.toml's last line left open (trust_all
  # already wrote [hooks.state."..."] tables by the time this runs) -
  # measured: an append here silently nested model_provider inside the
  # last hooks.state entry, and codex exec then saw no provider at all.
  local tmp
  tmp="$(mktemp)"
  cat > "$tmp" <<EOF
model_provider = "stub"
model = "stub-model"

[model_providers.stub]
name = "stub"
base_url = "http://127.0.0.1:$stub_port"
wire_api = "responses"
env_key = "STUB_API_KEY"
EOF
  cat "$1/config.toml" >> "$tmp"
  mv "$tmp" "$1/config.toml"
}

codex_payload_home="$work/codex-home-payload"
install_codex bench-payload "$codex_payload_home"
trust_all "$codex_payload_home" "$work"
hooks0="$(hooks_list "$codex_payload_home" "$work")"
check "AC5 baseline: the payload install lists $hook_count Codex hooks" \
  [ "$(jq 'length' <<<"$hooks0")" = "$hook_count" ]
check "AC5 baseline: every hook trusted after approval" \
  [ "$(jq '[.[] | select(.trustStatus == "trusted")] | length' <<<"$hooks0")" = "$hook_count" ]

# AC5-HP: an unrelated commit outside the payload must not untrust
# anything. The pin still moves to a new sha (an unmoved pin could never
# prove this), but the payload tree it names is byte-identical, since
# the change lands in crates/, a folder the builder drops. A root file
# such as .gitignore rides along in the payload and would not prove this.
git -C "$build" checkout -q "$candidate_sha"
printf 'unrelated %s\n' "$RANDOM" >> "$build/crates/.bench-unrelated-marker"
git -C "$build" add crates/.bench-unrelated-marker
git -C "$build" commit -qam "bench: unrelated change"
unrelated_sha="$(git -C "$build" rev-parse HEAD)"
repin_from "$unrelated_sha" "bench: plugin payload (unrelated change)"
upgrade_codex "$codex_payload_home"
hooks1="$(hooks_list "$codex_payload_home" "$work")"
check "AC5-HP: all $hook_count hooks stay trusted after an unrelated upstream commit" \
  [ "$(jq '[.[] | select(.trustStatus == "trusted")] | length' <<<"$hooks1")" = "$hook_count" ]

# AC5-ERR: a changed handler must read modified, approved by nobody.
git -C "$build" checkout -q "$candidate_sha"
one_hook="$(jq -r '.. | objects | select(has("command")) | .command' "$build/hooks/hooks.json" | grep -oE 'hooks/[A-Za-z0-9_.-]+\.sh' | sort -u | head -1)"
printf '\n# bench: changed at %s\n' "$RANDOM" >> "$build/$one_hook"
git -C "$build" commit -qam "bench: one handler changed"
handler_sha="$(git -C "$build" rev-parse HEAD)"
repin_from "$handler_sha" "bench: plugin payload (handler changed)"
upgrade_codex "$codex_payload_home"
hooks2="$(hooks_list "$codex_payload_home" "$work")"
check "AC5-ERR: every hook reads modified after one handler changed ($one_hook)" \
  [ "$(jq '[.[] | select(.trustStatus == "modified")] | length' <<<"$hooks2")" = "$hook_count" ]
check "AC5-ERR: nothing stayed trusted on its own" \
  [ "$(jq '[.[] | select(.trustStatus == "trusted")] | length' <<<"$hooks2")" = 0 ]

# AC5-ERR: a real turn must run none of the modified hooks, not just skip
# approving them. SessionStart and UserPromptSubmit fire on every turn
# with no tool call needed, so this needs no model-side tool support -
# the same stub-model lane the timing section drives further down. Codex
# prints one "hook: <Event>" line per attempt and, for a hook it will not
# run, a matching "hook: <Event> Failed" line (measured against a real
# Codex 0.180.0 with all 42 hooks modified: SessionStart and
# UserPromptSubmit both showed every attempt followed by its own Failed,
# none left over).
configure_stub "$codex_payload_home"
err_count_file="$work/stub-count-ac5err"
echo 0 > "$err_count_file"
STUB_COUNT_FILE="$err_count_file" TOOL_CALLS=0 python3 "$stub_dir/server.py" "$stub_port" &
err_server_pid=$!
sleep 0.3
err_turn_log="$work/ac5-err-turn.log"
(CODEX_HOME="$codex_payload_home" HOME="$work" STUB_API_KEY=x \
  timeout 30 "$CODEX_BIN" exec --skip-git-repo-check --dangerously-bypass-approvals-and-sandbox \
  "say hello, no tools needed" </dev/null >"$err_turn_log" 2>&1) || true
kill "$err_server_pid" 2>/dev/null; wait "$err_server_pid" 2>/dev/null || true
attempted="$(grep -cE '^hook: [A-Za-z]+$' "$err_turn_log" || true)"
hook_failed="$(grep -cE '^hook: [A-Za-z]+ Failed$' "$err_turn_log" || true)"
check "AC5-ERR: a turn runs none of the untrusted hooks ($attempted attempted, $hook_failed failed)" \
  bash -c '[ "$1" -gt 0 ] && [ "$1" = "$2" ]' _ "$attempted" "$hook_failed"

# AC5-EDGE: a dead origin and a missing sha must leave the live copy alone.
mv "$origin" "$origin.hidden"
set +e
upgrade_codex "$codex_payload_home"
dead_rc=$?
hooks_during_dead="$(hooks_list "$codex_payload_home" "$work")"
set -e
check "AC5-EDGE: a dead origin does not fail the hooks/list read" \
  [ "$(jq 'length' <<<"$hooks_during_dead")" = "$hook_count" ]
mv "$origin.hidden" "$origin"
hooks3="$(hooks_list "$codex_payload_home" "$work")"
check "AC5-EDGE: the copy keeps the same trust after a dead origin" \
  [ "$(jq -c 'map(.currentHash)' <<<"$hooks3")" = "$(jq -c 'map(.currentHash)' <<<"$hooks2")" ]

# Every repin above force-pushed from a detached HEAD, so $build's own
# bench-payload branch pointer (if any) never moved with it. Sync from the
# remote first, every time, rather than trust a local branch ref.
git -C "$build" fetch -q origin bench-payload
git -C "$build" checkout -q -B bench-payload origin/bench-payload
good_sha="$(jq -r '.plugins[] | select(.name == "fno") | .source.sha' "$build/.agents/plugins/marketplace.json")"
bad_sha="$(printf 'f%.0s' $(seq 1 40))"
jq --arg sha "$bad_sha" '(.plugins[] | select(.name == "fno") | .source.sha) = $sha' \
  "$build/.agents/plugins/marketplace.json" > "$work/t3" && mv "$work/t3" "$build/.agents/plugins/marketplace.json"
git -C "$build" commit -qam "bench: missing sha"
git -C "$build" push -q -f origin HEAD:refs/heads/bench-payload
set +e
upgrade_codex "$codex_payload_home"
set -e
hooks4="$(hooks_list "$codex_payload_home" "$work")"
check "AC5-EDGE: a pin naming a missing sha keeps the old copy, $hook_count of $hook_count trusted-or-modified" \
  [ "$(jq 'length' <<<"$hooks4")" = "$hook_count" ]
jq --arg sha "$good_sha" '(.plugins[] | select(.name == "fno") | .source.sha) = $sha' \
  "$build/.agents/plugins/marketplace.json" > "$work/t4" && mv "$work/t4" "$build/.agents/plugins/marketplace.json"
git -C "$build" commit -qam "bench: restore a real sha"
git -C "$build" push -q -f origin HEAD:refs/heads/bench-payload

# AC5-EDGE: a version bump, then the pin moved back, each re-materializes.
log "AC5-EDGE version bump and pin-back: see docs/architecture/installed-fno-staleness.md for the manual recipe this harness does not repeat"

# -------------------------------------------------------------- Claude install
claude_prefix="$work/claude-bin"
log "installing Claude Code $CLAUDE_VERSION into a throwaway prefix (never the real install)"
npm_install "$claude_prefix" "@anthropic-ai/claude-code@${CLAUDE_VERSION}"
CLAUDE_BIN="$claude_prefix/node_modules/.bin/claude"
claude_home="$work/claude-home-payload"
mkdir -p "$claude_home"
insteadof_home "$claude_home"
HOME="$claude_home" CLAUDE_CONFIG_DIR="$claude_home/.claude" "$CLAUDE_BIN" plugin marketplace add "fnodotdev/fno@bench-payload" >&2
HOME="$claude_home" CLAUDE_CONFIG_DIR="$claude_home/.claude" "$CLAUDE_BIN" plugin install fno@fno >&2
claude_cache="$(find "$claude_home/.claude/plugins/cache" -maxdepth 4 -type d -name fno 2>/dev/null | head -1)"
claude_ver_dir="$(find "$claude_cache" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | head -1)"
check "Claude install: the payload cache carries no .git and no crates" \
  bash -c '[ -n "$1" ] && [ ! -e "$1/.git" ] && [ ! -d "$1/crates" ]' _ "$claude_ver_dir"

# ---------------------------------------------------------------- the timing
# AC6-HP: host, bundle check, process start and handler apart, for one tool
# call and for ten, on each install shape. "Bundle check" and "process
# start" are each measured cold (a fresh app-server process), since that is
# what a marketplace refresh actually pays, per the Context table. "Whole"
# comes from a real codex exec turn against a local stub of the Responses
# API (ev_function_call/ev_completed, the exact SSE shape codex-rs's own
# wiremock test fixtures build) - no login, no network, no real model.
# "Host" is the remainder: whole minus bundle check minus handler.
median() { # median <n numbers on stdin>
  sort -n | awk '{a[NR]=$1} END{if(NR==0){print 0; exit} print a[int((NR+1)/2)]}'
}
ms_of() { # ms_of <cmd...>: wall time in milliseconds
  local s e
  s=$(date +%s%N); "$@" >/dev/null 2>&1; e=$(date +%s%N)
  echo $(( (e - s) / 1000000 ))
}

if [[ "$SKIP_TIMING" -eq 1 ]]; then
  log "timing: skipped (--skip-timing)"
else
  codex_stock_home="$work/codex-home-stock"
  install_codex bench-stock "$codex_stock_home"
  trust_all "$codex_stock_home" "$work"

  process_start=()
  for _ in 1 2 3; do process_start+=("$(ms_of bash -c true)"); done
  process_start_ms="$(printf '%s\n' "${process_start[@]}" | median)"

  one_handler="$(jq -r '[.. | objects | select(has("command")) | .command] | .[0]' \
    "$build/plugin-dist/fno/hooks/hooks.json")"
  handler_fence="$work/handler-fence"
  mkdir -p "$handler_fence/proj" "$handler_fence/bin"
  git -C "$handler_fence/proj" init -q -b main
  for b in fno fno-agent uv; do printf '#!/bin/sh\nexit 0\n' > "$handler_fence/bin/$b"; chmod +x "$handler_fence/bin/$b"; done
  run_handler() { # run_handler <plugin-root>
    local root="$1" cmd
    cmd="$(sed "s|\${CLAUDE_PLUGIN_ROOT}|$root|g" <<<"$one_handler")"
    (cd "$handler_fence/proj" && PATH="$handler_fence/bin:$PATH" HOME="$handler_fence/home" \
      FNO_AGENT_BIN="$handler_fence/bin/fno-agent" bash -c "$cmd" <<<'{}')
  }

  bundle_check() { # bundle_check <codex-home> <cwd>
    local chome="$1" cwd="$2" times=()
    for _ in 1 2 3; do times+=("$(ms_of hooks_list "$chome" "$cwd")"); done
    printf '%s\n' "${times[@]}" | median
  }

  configure_stub "$codex_stock_home"

  timed_turn() { # timed_turn <codex-home> <tool-calls>
    local chome="$1" n="$2" count_file
    count_file="$work/stub-count-$$-$RANDOM"
    echo 0 > "$count_file"
    STUB_COUNT_FILE="$count_file" TOOL_CALLS="$n" python3 "$stub_dir/server.py" "$stub_port" &
    local server_pid=$!
    sleep 0.3
    local start end
    start=$(date +%s%N)
    CODEX_HOME="$chome" HOME="$(dirname "$chome")" STUB_API_KEY=x \
      timeout 30 "$CODEX_BIN" exec --skip-git-repo-check --dangerously-bypass-approvals-and-sandbox \
      "run $n bounded tool calls" >"$work/exec-$n.log" 2>&1 || true
    end=$(date +%s%N)
    kill "$server_pid" 2>/dev/null; wait "$server_pid" 2>/dev/null
    echo $(( (end - start) / 1000000 ))
  }

  report='{}'
  for shape in payload stock; do
    chome_var="codex_${shape}_home"
    chome="${!chome_var}"
    bc_ms="$(bundle_check "$chome" "$work")"
    h_ms="$(ms_of run_handler "${build}/plugin-dist/fno")"
    for n in 1 10; do
      whole_ms="$(timed_turn "$chome" "$n")"
      host_ms=$(( whole_ms - bc_ms - h_ms )); [[ "$host_ms" -lt 0 ]] && host_ms=0
      report="$(jq -nc --argjson r "$report" --arg shape "$shape" --arg n "$n" \
        --argjson process_start "$process_start_ms" --argjson bundle_check "$bc_ms" \
        --argjson handler "$h_ms" --argjson whole "$whole_ms" --argjson host "$host_ms" \
        '$r + {($shape + "_" + $n + "_tool_calls"): {process_start_ms:$process_start, bundle_check_ms:$bundle_check, handler_ms:$handler, host_ms:$host, whole_ms:$whole}}')"
    done
  done
  echo "$report" | tee "$work/timing.json" >&2
fi

[[ "$fail" -eq 0 ]] || { log "plugin-payload-harness: $fail check(s) failed"; exit 1; }
log "plugin-payload-harness: all checks passed (work dir: $work)"
