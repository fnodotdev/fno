#!/usr/bin/env bash
# title: L01 - install and prove it: version, config doctor, whoami
#
# One of twelve agentic recording lessons (docs/recording/README.md).
# The three beats are the prove-it tour a fresh install earns: the
# version, the resolved settings (this cast's proof that everything runs
# against the demo state root, not the machine's), and the session's own
# operating stack. `fno doctor` has no beat here on purpose: it reads the
# machine's process table (pane keepers, telemetry), which no demo world
# can isolate, so its output can never be demo-honest.
#
# Play it directly for a live demo, or produce the cast through the
# runner: docs/recording/run.sh L01
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
# shellcheck source=../lib/demo-env.sh
source "$REPO_ROOT/docs/recording/lib/demo-env.sh"

demo_world_init L01

demo_title "L01" "install and prove it"
demo_note "This cast runs against a throwaway demo world: its own state root, its own graph, demo- prefixed ids. Nothing here touches a real project."

# 1. The installed surface.
demo_beat "fno version"

# 2. The resolved settings. The state_dir line is the proof of isolation:
# everything below it lives in the demo root.
demo_beat "fno config doctor"

# 3. This session's operating stack.
demo_beat "fno whoami"

demo_note "version, config doctor, whoami: three reads, one install, no live-system fact on screen."
