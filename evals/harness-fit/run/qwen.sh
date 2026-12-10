#!/bin/bash
# Run one Qwen-comparison arm over its 10 tasks (README Amendment 18):
#   qwen.sh <arm> <repeat> <log>      arm: sonnet | glm | studio64 | babyspark
# The tasks span two banks, so the arm runs once per bank under one cohort.
HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/../../.." && pwd)"
WS="${HARNESS_FIT_WS:-$HOME/evals-workspace/harness-fit}"
ARM="$1"
REPEAT="$2"
exec >> "$3" 2>&1
set -a; . "$HOME/.fno/.env"; set +a
export FNO_CONFIG="$WS/run1-config.toml"
cd "$REPO" || exit 1
run() {
  fno doctor evals run --bank "$1" --task "$2" --lane "qwen-cmp-$ARM" \
    --cohort "qwen-cmp-$ARM" --repeat "$REPEAT" -y
}
run "$REPO/evals/harness-fit/bank" replay-x-5baf,replay-x-861c,replay-x-f188 || exit
run "$REPO/evals/bank" capability-stage-target-commit-guard,capability-stage-target-fold-order,capability-stage-target-mail-sender,capability-stage-target-rebuild-scope,capability-stage-review-swallowed-error,capability-stage-review-decorative-test,capability-stage-review-argv-split
