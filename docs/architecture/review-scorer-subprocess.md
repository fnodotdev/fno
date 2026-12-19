# Review confidence scorer (retired)

**This design is history. No current code scores findings with a subprocess.** To review a change today, read [the review guide](../guides/review.md) and [review lanes](review-lanes.md).

## What it was

The review once ran a panel of six agents through `claude -p`. A second `claude -p` call then gave each finding a confidence score. Findings below 80 were dropped before the report. The scorer and the panel were Python, and both left with the Python runtime.

## What replaced it

One reviewer now reads the whole diff. It checks each finding before it reports it, and labels it CONFIRMED, PLAUSIBLE or REFUTED. A finding that names no source line is dropped. No score is involved.

## What the old design taught

- Use the login that the harness already has. A direct API call needs a second credential for one small task.
- Send small questions together. Each `claude -p` call cost about 500 ms before it did any work.
- Report each scorer failure on stderr. A failed call scored 0, and a score of 0 drops the finding.
