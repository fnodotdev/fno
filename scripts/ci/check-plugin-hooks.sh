#!/usr/bin/env bash
# Packaged-hook acceptance. The generated plugin tree is retired (the
# catalogs pin a git-subdir payload directly), so this builds that payload
# with the release leg's own builder and runs every proof against it - what
# an install actually gets, not a raw archive of HEAD. CI-only.
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true ]] || { echo 'run plugin-hook acceptance in CI' >&2; exit 1; }
repo=$(git rev-parse --show-toplevel)
scratch=$(mktemp -d)
plant=$(mktemp -d)
trap 'chmod -R u+w "$scratch"; rm -rf "$scratch" "$plant"' EXIT
sha=$(git rev-parse HEAD)

payload_tree=$(bash "$repo/scripts/release/build-plugin-payload.sh" HEAD | jq -r .payload_tree)
mkdir "$scratch/source" "$scratch/full"
git archive "$payload_tree" | tar -x -C "$scratch/source"
git archive HEAD | tar -x -C "$scratch/full"
tree="$scratch/source"

# A stamped tree carries SOURCE_COMMIT at its root; write it here so the
# session-start comparison has a stamp to read in the payload.
printf '%s\n' "$sha" > "$tree/SOURCE_COMMIT"

# AC1-ERR: a kept file that reads a dropped folder under the plugin root
# must refuse the build, named, before anything ships.
git -C "$repo" archive HEAD | tar -x -C "$plant"
git -C "$plant" init -q -b main
git -C "$plant" config user.name ci
git -C "$plant" config user.email ci@example.invalid
# A detached auto-gc still writing objects fails the EXIT trap's rm -rf.
git -C "$plant" config gc.auto 0
git -C "$plant" config maintenance.auto false
git -C "$plant" add -A
git -C "$plant" commit -qm plant-base
printf '\n# references ${PLUGIN_ROOT}/crates/x\n' >> "$plant/hooks/write-gate.sh"
git -C "$plant" commit -qam plant-dropped-read
plant_sha=$(git -C "$plant" rev-parse HEAD)
if out=$(cd "$plant" && bash "$repo/scripts/release/build-plugin-payload.sh" "$plant_sha" 2>&1); then
  echo "the builder must refuse a planted dropped-folder read:" >&2
  echo "$out" >&2
  exit 1
fi
grep -qF 'hooks/write-gate.sh' <<<"$out"

# A shipped file that names a docs page must name one that exists.
git -C "$plant" checkout -q HEAD~1
printf '\n# see docs/architecture/no-such-page.md\n' >> "$plant/hooks/write-gate.sh"
git -C "$plant" commit -qam plant-missing-page
if out=$(cd "$plant" && bash "$repo/scripts/release/build-plugin-payload.sh" HEAD 2>&1); then
  echo "the builder must refuse a named docs page that does not exist" >&2
  exit 1
fi
grep -qE 'no-such-page\.md, named at hooks/write-gate\.sh:[0-9]+' <<<"$out"

# A program can exit before it reads its input. The writer in front of it then
# prints "Broken pipe" by chance, and the comparison below reads that as a
# difference. jq, sed and tr read all their input, so only a pipe into one of
# our own programs needs the guard.
unguarded=$(grep -nE '(printf|jq -n) .* \| *("?\$|bash |fno|hook_run|with_timeout)' "$repo"/hooks/*.sh |
  grep -vE '2>/dev/null \| |^[^:]+:[0-9]+: *#' || true)
if [[ -n "$unguarded" ]]; then
  echo "add 2>/dev/null to the writer of these pipes:" >&2
  echo "$unguarded" >&2
  exit 1
fi

# Unknown #2: dropping crates/tests/evals/cli/scripts/.github must not
# change any Claude hook's observable behavior. Some of these hooks shell
# out to the real fno-agent/fno binaries and read $PWD as a repo root, so
# every run is fenced: cwd is a throwaway git repo (never this checkout),
# FNO_AGENT_BIN and a stub fno/fno-agent/uv on PATH stand in for the real
# binaries, and HOME is scratch. Same fence both times, so a mismatch can
# only come from the missing folders.
fakeproj="$scratch/fakeproj"
stubbin="$scratch/stubbin"
mkdir -p "$fakeproj" "$stubbin" "$scratch/cmphome"
git -C "$fakeproj" init -q -b main
git -C "$fakeproj" config user.name ci
git -C "$fakeproj" config user.email ci@example.invalid
for b in fno fno-agent uv python3; do
  printf '#!/bin/sh\nexit 0\n' > "$stubbin/$b"
  chmod +x "$stubbin/$b"
done
mismatch=0
total=0
while IFS= read -r cmd_b64; do
  cmd=$(base64 -d <<<"$cmd_b64")
  total=$((total + 1))
  full_cmd=$(sed "s|\${CLAUDE_PLUGIN_ROOT}|$scratch/full|g" <<<"$cmd")
  payload_cmd=$(sed "s|\${CLAUDE_PLUGIN_ROOT}|$tree|g" <<<"$cmd")
  full_out=$( (cd "$fakeproj" && PATH="$stubbin:$PATH" HOME="$scratch/cmphome" \
    FNO_AGENT_BIN="$stubbin/fno-agent" bash -c "$full_cmd" <<<'{}') 2>&1) && full_rc=0 || full_rc=$?
  payload_out=$( (cd "$fakeproj" && PATH="$stubbin:$PATH" HOME="$scratch/cmphome" \
    FNO_AGENT_BIN="$stubbin/fno-agent" bash -c "$payload_cmd" <<<'{}') 2>&1) && payload_rc=0 || payload_rc=$?
  if [[ "$full_rc" != "$payload_rc" || "$full_out" != "$payload_out" ]]; then
    echo "hook behavior differs without the dropped folders: $cmd" >&2
    echo "  full:    rc=$full_rc out=$full_out" >&2
    echo "  payload: rc=$payload_rc out=$payload_out" >&2
    mismatch=$((mismatch + 1))
  fi
done < <(jq -r '[.. | objects | select(has("command")) | .command] | .[] | @base64' "$repo/hooks/hooks.json")
# A bare `[[ ]]` right after a `while ... done < <(...)` loop does not trip
# set -e on some bash builds, so the pass/fail check is an explicit exit.
if [[ "$mismatch" -ne 0 ]]; then
  echo "packaged-hook parity failed: $mismatch of $total hook commands differ without the dropped folders" >&2
  exit 1
fi
echo "packaged-hook parity: $total commands, $mismatch mismatch(es)"

# The packaged joined-worker hook must relay the native judge's denial and
# start no uv. This job builds no fno-agent, so a stub answers the
# `hook join-partition-guard` arm with the judge's block shape; the judge's
# own decisions are unit-tested beside it in crates/fno-agent.
mkdir -p "$scratch/project/.fno/join-partition" "$scratch/bin" "$scratch/home"
printf '%s\n' '{"band":"one","deny_edit":["peer.rs"]}' > "$scratch/project/.fno/join-partition/ci-one.json"
printf '#!/bin/sh\ntouch "%s/uv-called"\nexit 1\n' "$scratch" > "$scratch/bin/uv"
printf '#!/bin/sh\n[ "$1 $2" = "hook join-partition-guard" ] || exit 2\ncat > "%s/judge-input"\nprintf '\''%%s\\n'\'' '\''{"decision":"block","reason":"peer.rs","hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"peer.rs"}}'\''\n' "$scratch" > "$scratch/bin/fno-agent"
chmod +x "$scratch/bin/uv" "$scratch/bin/fno-agent"
chmod -R a-w "$tree"
decision=$(printf '{"cwd":"%s/project","tool_input":{"file_path":"peer.rs"}}' "$scratch" |
    PATH="$scratch/bin:$PATH" HOME="$scratch/home" FNO_WORKER_NAME=ci-one \
    FNO_AGENT_BIN="$scratch/bin/fno-agent" \
    bash "$tree/hooks/join-partition-write-guard.sh")
jq -e '.decision == "block"' <<<"$decision"
grep -qF 'peer.rs' "$scratch/judge-input"
[[ ! -e "$scratch/uv-called" ]]

# Both matching and mismatching source versions exercise the shared warning.
printf '#!/bin/sh\nprintf '\''{"git_rev":"%s"}\\n'\''\n' "${sha:0:12}" > "$scratch/bin/fno"
chmod +x "$scratch/bin/fno"
[[ -z "$(PATH="$scratch/bin:$PATH" bash "$tree/hooks/plugin-source-session-start.sh")" ]]
other=000000000000
[[ "$sha" != "$other"* ]] || other=111111111111
printf '#!/bin/sh\nprintf '\''{"git_rev":"%s"}\\n'\''\n' "$other" > "$scratch/bin/fno"
chmod +x "$scratch/bin/fno"
PATH="$scratch/bin:$PATH" bash "$tree/hooks/plugin-source-session-start.sh" > "$scratch/warning"
grep -F 'Footnote source mismatch:' "$scratch/warning"
echo "plugin-hook CI proof: join-partition relay and source-mismatch warning hold on the payload"

# AC3-HP: the pin step writes the whole fno .source object - git-subdir,
# the payload path, the release tag and the tag commit's sha - to both
# catalogs, on a disposable copy so this never touches the real ones.
mkdir -p "$scratch/pin/.claude-plugin" "$scratch/pin/.agents/plugins" "$scratch/pin/.codex-plugin"
cp "$repo/.claude-plugin/marketplace.json" "$scratch/pin/.claude-plugin/marketplace.json"
cp "$repo/.agents/plugins/marketplace.json" "$scratch/pin/.agents/plugins/marketplace.json"
cp "$repo/.claude-plugin/plugin.json" "$scratch/pin/.claude-plugin/plugin.json"
cp "$repo/.codex-plugin/plugin.json" "$scratch/pin/.codex-plugin/plugin.json"
fake_sha=$(printf '%040d' 7)
(cd "$scratch/pin" && bash "$repo/scripts/release/move-plugin-pin.sh" v9.9.9 "$fake_sha")
for f in "$scratch/pin/.claude-plugin/marketplace.json" "$scratch/pin/.agents/plugins/marketplace.json"; do
  src=$(jq -r '.plugins[] | select(.name == "fno") | .source.source' "$f")
  path=$(jq -r '.plugins[] | select(.name == "fno") | .source.path' "$f")
  ref=$(jq -r '.plugins[] | select(.name == "fno") | .source.ref' "$f")
  gotsha=$(jq -r '.plugins[] | select(.name == "fno") | .source.sha' "$f")
  [[ "$src" == "git-subdir" && "$path" == "plugin-dist/fno" && "$ref" == "v9.9.9" && "$gotsha" == "$fake_sha" ]]
done
echo "pin proof: both catalogs hold git-subdir/plugin-dist/fno/v9.9.9/$fake_sha"
