# Phase Verifiers (SUPERSEDED)

This document described the pre-wedge gate-attestation / phase-verifier machinery
that the control-plane collapse removed (wedge + step 6).
There are no gate artifacts, no phase verifiers, and no promise-time self-grade.
Completion authority is exactly three external reads (PR + CI + reviews) plus a
budget ceiling, decided by `fno-agent loop-check`.

See [control-plane-loop.md](https://github.com/fnodotdev/fno/blob/main/docs/architecture/control-plane-loop.md) for the current model.
