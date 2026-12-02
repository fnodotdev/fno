#!/usr/bin/env bash
# title: L04 - design before code: the discovery receipt
#
# One of twelve agentic recording lessons (docs/recording/README.md).
# The inspect door is the local half of a design session: it reads the
# repo, the graph, pull-request evidence, database signals and the
# pitfalls corpus, and prints what it found plus what it could not.
# The dispatch leg hands a node to a background think session and bills
# a provider, so this cast stops at the receipt.
#
# Play it directly for a live demo, or produce the cast through the
# runner: docs/recording/run.sh L04
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
# shellcheck source=../lib/demo-env.sh
source "$REPO_ROOT/docs/recording/lib/demo-env.sh"

demo_world_init L04

demo_title "L04" "design before code"
demo_note "This cast runs against a throwaway demo world: its own repo, its own graph. Nothing here touches a real project."

# 1. The receipt: what the repo, the graph and the machine can prove
# before a line of design is written.
demo_beat 'fno do think inspect "cache product search for 60 seconds"'

demo_note "the receipt is the grounding: repository, graph, pull requests, database signals, pitfalls. The dispatch leg that runs a think session bills a provider, so this cast stops at the receipt."
