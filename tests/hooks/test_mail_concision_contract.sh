#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
GUIDE="$ROOT/skills/using-fno/GUIDE.md"
MAIL_SKILL="$ROOT/skills/mail/SKILL.md"
HOOK="$ROOT/hooks/session-start-using-fno.sh"

# skills/mail/SKILL.md still carries its own full copy (unconditional: every
# /fno:mail invocation reads it, tracked work or not).
grep -Fq "## Relay compression contract" "$MAIL_SKILL"
grep -Fq 'fno mux pane send' "$MAIL_SKILL"
grep -Fq "80 words or fewer" "$MAIL_SKILL"
grep -Fq "Keep technical terms" "$MAIL_SKILL"

# The one other home is GUIDE.md's "## Tracked work" section: the stub
# (skills/using-fno/SKILL.md) dropped its own copy, so a tracked session
# reads this one instead.
grep -Fq '**Relay compression contract.**' "$GUIDE"
grep -Fq 'fno mux pane send' "$GUIDE"
grep -Fq "80 words or fewer" "$GUIDE"
grep -Fq "Keep terms, commands, errors, numbers, negation exact" "$GUIDE"

# The hook injects the tracked section only for a joined, tracked project or
# a governed session; a fresh unjoined session in an untracked HOME gets
# nothing. HOME is pinned to the scratch dir so the real checkout's own
# tracking status never leaks into either read.
HOME_DIR="$(mktemp -d)"
trap 'rm -rf "$HOME_DIR"' EXIT
export HOME="$HOME_DIR" FNO_AGENT_HOME="$HOME_DIR/agents" FNO_HOME="$HOME_DIR/fno"
unset FNO_AGENT_BIN FNO_HOOK_HARNESS CODEX_PLUGIN_ROOT FNO_PLATFORM || true
mkdir -p "$FNO_AGENT_HOME/sessions/claude/other" && : >"$FNO_AGENT_HOME/sessions/claude/other/joined"
unjoined="$(CLAUDE_CODE_SESSION_ID=s1 CLAUDE_PLUGIN_ROOT="$ROOT" bash "$HOOK" </dev/null)"
[[ "$unjoined" == "{}" ]] || { echo "an unjoined session got a preamble: $unjoined"; exit 1; }

# A managed project (project.id set): the tracked-work section, carrying the
# relay contract, arrives even on a session that never joined. A fresh
# session id (s2, not s1) keeps its own once-per-session TrackedWork stamp
# from colliding with the untracked read above.
PROJECT_DIR="$HOME_DIR/project"
mkdir -p "$PROJECT_DIR/.fno"
printf '[project]\nid = "demo"\n' >"$PROJECT_DIR/.fno/config.toml"
(cd "$PROJECT_DIR" && CLAUDE_CODE_SESSION_ID=s2 CLAUDE_PLUGIN_ROOT="$ROOT" bash "$HOOK" </dev/null) | python3 -c '
import json
import sys

payload = json.load(sys.stdin)
context = payload["hookSpecificOutput"]["additionalContext"]
required = (
    "Relay compression contract",
    "fno mail send",
    "fno mail reply",
    "fno mux pane send",
    "80 words or fewer",
    "Keep terms, commands, errors, numbers, negation exact",
)
missing = [item for item in required if item not in context]
if missing:
    raise SystemExit(f"missing from SessionStart context: {missing}")
'

echo "mail concision contract reaches a tracked SessionStart, mail, and mux surfaces"
