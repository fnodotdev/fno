#!/usr/bin/env bash
# fno hook: structural guard - context-hooks.json cache/identity contract
#
# No producer whose script reads a session id, a session role, or a mail
# cursor - and no producer gated by an "audience" list - may sit in a group
# that context_run_leg caches per cwd. A cache hit there replays whichever
# session's run filled it to every OTHER session at that cwd; this is what
# let one lead's post-compact block, model attestation, mail drain and
# outstanding-work notice print under another session's identity. The live
# groups (claude-session-start-live, codex-whoami, codex-post-compact) never
# cache - see crates/fno-agent/src/runtime/hook/front/session_start.rs.
set -uo pipefail

HOOK_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$HOOK_DIR/../.." && pwd)"
HOOKS_JSON="${REPO_ROOT}/hooks/context-hooks.json"

FAIL=0
pass() { printf '[cache-contract] PASS: %s\n' "$1"; }
fail() { printf '[cache-contract] FAIL: %s\n' "$1"; FAIL=1; }

TMP="$(mktemp -d -t context-hooks-cache-contract.XXXXXX)"
trap 'rm -rf "$TMP"' EXIT

[[ -f "$HOOKS_JSON" ]] || { fail "hooks.json not found at $HOOKS_JSON"; exit 1; }
python3 -c "import json; json.load(open('$HOOKS_JSON'))" \
    || { fail "hooks.json failed JSON parse"; exit 1; }
pass "hooks.json parses"

# Not a VAR="$(... <<'EOF')" capture: an apostrophe in a quoted heredoc's
# body breaks bash's parse when the whole substitution sits inside double
# quotes (a real quirk, reproduced and dodged rather than relied on). The
# script writes its own answer to a file instead.
python3 - "$REPO_ROOT" "$HOOKS_JSON" "$TMP/violations.txt" <<'PYEOF'
import json, re, sys

repo, hooks_json, out_path = sys.argv[1], sys.argv[2], sys.argv[3]
data = json.load(open(hooks_json))

# Groups that already never cache (this file own doc comment names why).
LIVE_GROUPS = {"claude-session-start-live", "codex-whoami", "codex-post-compact"}

# Each pattern names one way a producer own answer binds to the calling
# session rather than the folder: a harness session id env marker, the
# event own session_id field, the session resolved role, or the a2a mail
# cursor a drain producer advances.
PATTERNS = [
    re.compile(r"CLAUDE_CODE_SESSION_ID"),
    re.compile(r"CODEX_SESSION_ID"),
    re.compile(r"CODEX_THREAD_ID"),
    re.compile(r"session_id", re.IGNORECASE),
    re.compile(r"FNO_SESSION_ROLE"),
    re.compile(r"drain-self"),
]

violations = []
for name, group in data["groups"].items():
    if name in LIVE_GROUPS:
        continue
    for p in group.get("producers", []):
        if "audience" in p:
            violations.append(name + "/" + p["id"] + ': has an "audience" list but sits in a cached group')
            continue
        script_rel = p["argv"][0].replace("${PLUGIN_ROOT}/", "")
        script_path = repo + "/" + script_rel
        try:
            text = open(script_path, encoding="utf-8", errors="replace").read()
        except OSError as e:
            violations.append(name + "/" + p["id"] + ": could not read " + script_path + ": " + str(e))
            continue
        for pattern in PATTERNS:
            if pattern.search(text):
                violations.append(name + "/" + p["id"] + ": " + script_rel + " matches /" + pattern.pattern + "/ but sits in a cached group")
                break

with open(out_path, "w") as f:
    f.write("\n".join(violations))
PYEOF

VIOLATIONS="$(cat "$TMP/violations.txt")"
if [[ -n "$VIOLATIONS" ]]; then
    while IFS= read -r line; do
        fail "$line"
    done <<< "$VIOLATIONS"
else
    pass "no cached group (claude-session-start, codex-session-start) holds a session-, role-, or mail-cursor-bound producer"
fi

# The admit arm: a genuinely identity-bound producer in a live group is not
# a violation - guards against a pattern or group list that refuses
# everything.
python3 - "$HOOKS_JSON" "$TMP/missing.txt" <<'PYEOF'
import json, sys

hooks_json, out_path = sys.argv[1], sys.argv[2]
data = json.load(open(hooks_json))
live = data["groups"]["claude-session-start-live"]["producers"]
names = {p["id"] for p in live}
needed = {"inject-fno-agent-whoami", "register-session-start", "inject-mail-drain-session-start",
          "outstanding-session-start", "operator-capture-nudge"}
missing = needed - names
with open(out_path, "w") as f:
    f.write(",".join(sorted(missing)))
PYEOF

ADMIT_CHECK="$(cat "$TMP/missing.txt")"
if [[ -n "$ADMIT_CHECK" ]]; then
    fail "claude-session-start-live is missing: $ADMIT_CHECK"
else
    pass "claude-session-start-live still holds every known identity-bound producer"
fi

exit $FAIL
