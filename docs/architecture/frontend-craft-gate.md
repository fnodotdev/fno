<!-- style-exception: mechanical command rename preserves pre-existing prose -->
# Frontend-craft gate

Stops frontend work from silently skipping the frontend-craft (`/impeccable`)
pass. Before this change, three independent gaps combined so a `/target` run
could ship a new UI surface as plain code with no craft pass and no warning:

1. `has_ui` defaulted to `false` at init (M profile), even for obvious UI
   changes. The changeset does not exist at init time, so the planner could
   not pre-declare it correctly. This silently skipped the browser gate too.
2. Executor resolution (`impeccable` for frontend files) only ran on the
   `/execute waves` dispatch path. The inline `/execute` path and the
   substituted-executor path bypassed it, so frontend work ran as plain `do`.
3. Nothing enforced that a craft pass ran. Skipping it was invisible.

The fix splits into two correctness fixes plus one config-gated enforcement
gate, layered so each builds on the previous.

## Bug 1: gate-time `has_ui` derivation

The single source of truth for the globs is the native executor-route door
`crates/fno-agent/src/spawn/executor_route.rs` (the worker-family port deleted
the Python leg): `is_frontend_surface_path()` / `any_frontend_surface()`
plus the `fno agent internal target executor-route surface [--has-ui]` stdin door.
`infer-has-ui.sh` delegates to that door so routing and `has_ui` share one
copy of the patterns.

## Bug 2: executor resolution on the inline path

`scripts/lib/resolve-plan-executor.sh` resolves the executor for a flat plan
(the `/execute` granularity), extracting the plan's declared file list plus any
plan-level `executor:` and running the same three-tier resolver `/execute waves`
uses per task. `/execute`'s skill body (step 1b) consults it so a frontend plan
routes to `/impeccable` on the inline path too, making the gate satisfiable
rather than a deadlock.

## Bug 3: the config-gated frontend-craft gate

```
config.gates.frontend_craft: off | warn | block   # default: warn
config.gates.frontend_craft_executor: <name> | none  # optional presence override
```

| Condition | Result |
|-----------|--------|
| mode `off` | disabled (no-op) |
| no frontend-craft executor installed | no-op |
| not a UI change (`has_ui` effective false) | not applicable |
| UI change, craft pass ran | gate satisfied |
| UI change, craft pass missing, mode `warn` (default) | hook-event + notify, does NOT block |
| UI change, craft pass missing, mode `block` | promise blocked |

The default is `warn`, OSS-safe: a brand-new install without `impeccable`
gets a no-op, and an install with `impeccable` gets a nudge rather than a
hard stop. Set `config.gates.frontend_craft: block` to make it bite.

### Satisfying the gate

The craft owner (`frontend-executor` via `/execute waves`, or `/impeccable` via
`/execute`) flips the gate and writes the artifact:

```bash
fno gate set frontend_craft_passed true
# + write .fno/artifacts/frontend_craft-<session_id>.md
#   frontmatter: phase: frontend_craft, session_id, approved: true
```

See [skills/target/references/gate-artifacts.md](../../skills/target/references/gate-artifacts.md).

### Presence detection

`frontend_craft_present()` resolves in order: the `FRONTEND_CRAFT_PRESENT`
env seam (tests / explicit operator override), then
`config.gates.frontend_craft_executor`, then a filesystem probe for an
installed `impeccable` skill. It defaults to ABSENT when nothing is found,
so the gate stays a no-op for installs that never added a craft executor.

## Follow-up

The gate booleans and phase verifiers described here were removed in the control-plane collapse. The executor-route matcher remains in use.