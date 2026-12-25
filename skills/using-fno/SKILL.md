---
name: using-fno
description: Explain when to use Footnote workflow skills versus atomic fno CLI commands.
allowed-tools: Read
---

# You are in a footnote-enabled project

The `footnote` plugin is installed. Two surfaces compose: workflow skills and atomic `fno` CLI commands. Never hand-edit the state files the CLI manages.

**Workflow commands** run plugin-qualified: `/fno:target`, `/fno:think`, `/fno:review`, `/fno:ship pr`, `/fno:fix`. Codex spells `$fno:`. **CLI primitives** run exact state transitions: `fno backlog done <id>`, `fno do pr status <n>`. A state transition runs the CLI primitive, never a skill.

**Missing `fno`?** Nothing installs `fno` unasked: the hooks only print the install plan. If absent, tell the user the installer fetches the release tarball, checks its sha256, and links binaries into `~/.local/bin`, then ask. On a yes run `bash "${CLAUDE_PLUGIN_ROOT}/.claude-plugin/postinstall.sh"`: `installer exit 0` means done, any other exit means failed. Bare `fno` works once `~/.local/bin` is on PATH. Only a no blocks: say what is blocked and stop cleanly. Then run the user's command right here.

**Full guide:** the version-matched guide prints on demand: `fno whoami guide` whole, `fno whoami guide <topic>` for one.

**Work items:** save one only on the user's ask, or on a "## Tracked work" section from fno in this session. Otherwise save nothing. You can offer it once in your reply.

## Known Limitations and Deferred Work

- Live mail receipts go stale. Read [LIMITATIONS.md](LIMITATIONS.md).
