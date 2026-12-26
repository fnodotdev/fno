#!/usr/bin/env bash
# title: L15 - mux: panes you can run, read, type into and kill
#
# One of twelve agentic recording lessons (docs/recording/README.md).
# The demo world runs its own mux server, so every pane beat is real:
# a shell pane that types back, a second pane split beside it, and the
# teardown that leaves nothing behind.
#
# Play it directly for a live demo, or produce the cast through the
# runner: docs/recording/run.sh L15
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
# shellcheck source=../lib/demo-env.sh
source "$REPO_ROOT/docs/recording/lib/demo-env.sh"

demo_world_init L15

demo_title "L15" "mux: the terminal multiplexer"
demo_note "This cast runs against a throwaway demo world: its own state root, its own mux sockets, nothing shared with the machine's fleet."

# 1. No sessions yet.
demo_beat "fno mux ls"

# 2. Start the demo world's server. It dies with its last pane.
eval 'fno mux server --server demo & SERVER_PID=$!; sleep 2'
demo_track "$SERVER_PID"

demo_beat "fno mux ls"

# 3. A pane running a plain shell.
demo_beat "fno mux pane run --server demo -- /bin/sh -i"

# 4. Type into it: set a neutral prompt, then run a command. The pane
# executes what it receives, live.
demo_type_keys 1 'PS1="demo $ "'
sleep 0.8
demo_type_keys 1 'echo typed-by-the-runner'
sleep 0.8

# 5. Read its screen.
demo_beat "fno mux pane read 1 --server demo"

# 6. A second pane, split beside the first, running a loop.
demo_beat "fno mux pane run --server demo --at 1 --split right -- sh -c 'while :; do date \"+builder %H:%M:%S\"; sleep 5; done'"

demo_beat "fno mux pane ls --server demo"

# 7. The teardown: kill the panes; the server leaves with the last one.
demo_beat "fno mux pane kill 2 --server demo"
demo_beat "fno mux pane kill 1 --server demo"
sleep 1

# 8. The proof: no sessions left.
demo_beat "fno mux ls"

demo_note "run, send, read, kill: panes are the unit the agents live in."
