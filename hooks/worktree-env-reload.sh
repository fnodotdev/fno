#!/usr/bin/env bash
# fno hook: CwdChanged and FileChanged - worktree env reload
#
# When Claude cd's into a worktree or a watched file changes, this hook
# writes the direnv-exported env vars to CLAUDE_ENV_FILE so subsequent
# Bash commands use worktree-specific config. direnv only: a project
# without direnv gets an empty reload, never a .env parse (D3838).
set -uo pipefail

# CLAUDE_ENV_FILE is set by CC - it's the file CC sources before each Bash command
[[ -n "${CLAUDE_ENV_FILE:-}" ]] || exit 0

# If direnv is available and .envrc exists, use it (handles everything)
if command -v direnv >/dev/null 2>&1 && [[ -f ".envrc" ]]; then
    : > "$CLAUDE_ENV_FILE"
    direnv export bash >> "$CLAUDE_ENV_FILE" 2>/dev/null
    exit 0
fi

# Clear previous env before reloading (prevent unbounded growth)
: > "$CLAUDE_ENV_FILE"
exit 0
