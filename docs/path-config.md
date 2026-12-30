# Path configuration

footnote stores config and irreplaceable data under `~/.fno/` by default. Rebuildable caches land at the OS cache location (`~/Library/Caches/fno` on macOS, `$XDG_CACHE_HOME/fno` elsewhere). Binaries land at the data home (`~/.local/share/fno`), and logs at the state home (`~/.local/state/fno`). Every path is configurable via `~/.fno/config.toml`, and each class home also takes an env carrier (`FNO_CACHE_HOME`, `FNO_DATA_HOME`, `FNO_STATE_HOME`). This page documents the full schema, environment variables, template variables, and the migration flow. The class map and retention table: [state-root inventory](state-root-inventory.md#class-homes).

## Is this page for you?

You are hunting where fno put a file, or moving state between machines and disks. This page owns every path key, its env override, and the legacy migration flow. Misreading it edits state in a checkout, and the real state lives outside and wins.

Not for: what each state file means or who owns it. Those are the subsystem docs (backlog, target, loop), and the spaces layout is the next section.

## The project space

Project state lives OUTSIDE the checkout, in one space per repository: `~/.fno/spaces/<slug>/`. The slug is the canonical repo root's path with `/` swapped for `-`. That is Claude's project-dir shape: read the directory name, see the path. The slug is keyed on the canonical checkout (the git common dir's). Every worktree of one repo resolves to the SAME space, so no state is ever committed by accident. Cross-worktree state (the events journal, repo-local claims, leads, plans, inbox, status sinks) sits at the space root. Per-worktree state (the target manifest, the run log, the scratchpad) sits at `<space>/worktrees/<worktree basename>/`. The only fno file left inside a checkout is `.fno/config.toml` (committed project config) plus the sandbox-denied breadcrumb. `FNO_SPACES_DIR` overrides the spaces root outright (tests pin it). `config.paths.spaces_dir` is the config form, and unset the root is `<state_dir>/spaces`. The first resolve of a moved file migrates the legacy `<repo>/.fno/<file>` into the space and leaves a `<repo>/.fno/MOVED-TO` pointer naming it.

## Quick start

Run `fno config doctor` to see your current resolved paths and detect common problems:

```
[doctor] settings source: /Users/you/.fno/config.toml
[doctor] schema_version: 1
[doctor] state_dir: /Users/you/.fno

[doctor] OK; no suspicious paths detected.
```

Exit code 0 means clean. Non-zero means at least one path needs attention.

## Settings file location

The CLI reads every candidate that exists and **deep-merges** them, with higher-priority files overriding lower-priority ones key-by-key. Candidate priority, highest first:

1. `$FNO_CONFIG` (explicit path override; when set, the only candidate)
2. `<repo-root>/.fno/config.toml` (project-local to this checkout)
3. `<canonical-root>/.fno/config.toml` (the main checkout's config, reached via `git worktree list`, so a linked worktree reads shared project config; deduped when it equals candidate 2)
4. `~/.fno/config.toml` (per-user global)
5. Built-in defaults (when no file exists)

The merge is per key: nested maps merge recursively, while scalars and lists replace wholesale (a project-level `config.external_reviewers` list fully replaces the global one rather than appending). A key absent from a higher-priority file falls through to the next file down. So the per-user global can hold shared defaults (for example `config.obsidian.vault`) while each repo's project-local file sets only its deltas (for example `config.post_merge.parking_lot_path`). The project-local file no longer shadows the entire global; it overrides only the keys it actually sets.

The loader has one chain with two seeds. `load_settings()` seeds it from the current checkout, while `load_settings_for_repo(root)` seeds it from the explicit worktree or checkout root. Both use worktree config over canonical config over global config, and both apply a real worktree `config.local.toml` only through the allowlisted local keys. The explicit repo loader does not let ambient `FNO_CONFIG` replace the root supplied by its caller.

The approvals store under `state_dir` follows `FNO_STATE_DIR` or the machine config only. A project file's `state_dir` never moves it.

Pointing `state_dir` at a per-project root is how one checkout gets its own graph, ledger, briefs, agent registry and mail bus. `fno config project init <id>` writes that key for you and prints which half of the environment it actually isolated: see [project environments](architecture/fno-project-environments.md). The mux socket directory (`<state_dir>/mux/`) follows the same key, with two limits. The mux reads the EXPLICIT tier only: a pinned `FNO_CONFIG`, or the global config. A project-local `config.toml` does NOT move the mux. The mux is one fleet per machine, invoked from many directories. An ambient project tier splits external callers (leads, watchdogs, mail inject) off the sessions they manage. A project that needs its own mux pins `FNO_CONFIG` or sets `FNO_MUX_DIR` in its shells. And the value must be one the mux can follow on its own: an absolute path or a `~` path. Relative values, template variables, `$VAR` references, and `~user` forms are declined with a warning. Python's own cross-project surfaces (ledger, operator lane) apply the same rule to a relative `state_dir`. `FNO_MUX_DIR` still overrides the dir outright. A pinned `FNO_CONFIG` can also carry no usable `state_dir`, because the file is unparseable or the key is absent. The socket dir then lands beside the pinned file, with a warning, never back on the real `~/.fno/mux`. When sessions still sit at the pre-config-chain root `~/.fno/mux` while this process resolves elsewhere, `fno mux doctor` warns. A dir abandoned by a `state_dir` CHANGE is not tracked. Re-point or kill servers there by hand.

This matches the shell reader (`scripts/lib/config.sh`, which already does per-key local-over-global fallback) and the provider loader, so all three config surfaces agree on precedence. Note `fno config get` only resolves schema-modeled keys (`config.{state_dir, plans_dir, paths.*, obsidian, project, blueprint, post_merge, target}`); unmodeled keys such as `external_reviewers`, `auto_merge`, `gates`, and `budget_cap` are read only by the shell reader.

### The review/merge-deciding leaves are main-checkout-only

`fno config get` is not a window onto this: `review.*` is not schema-modeled there at all.

The leaves that decide whether a PR merges follow a stricter rule than the general precedence above. They are `review.posture`, `review.human`, `review.required_bots`, `review.github_apps`, `review.optional_apps`, `review.reviewers`, `review.self_review_required`, `review.peers`, `review.peer_identity`, `review.max_rounds`, `review.carry_interdiff_lines`, `review.github_approval_satisfies`, `ci.declared_none`, `external_reviewers`, and the top-level `done_probes`. A worktree's own `.fno/config.toml` is never read for these, stricter or not.

The same rule covers the settings that decide whether and how a merge runs once review clears. They are `auto_merge.enabled` (and its legacy `[dispatch] auto_merge` spelling), `auto_merge.require_checks_pass`, `auto_merge.require_fresh_ci`, `auto_merge.remediation`, `merge.visual_paint_paths`, `preflight.required`, and `review.cross_model.enabled`. `autonomy.mode` and `autonomy.allow` follow the same rule, but only for the merge action. A worktree cannot widen its own autonomy to arm an unasked merge the main checkout never granted. The fleet-restart and law actions stay worktree-first, unchanged. `auto_merge.merge_strategy` and `auto_merge.delete_branch_on_merge` stay worktree-first too. They decide how a merge runs once one is already granted, never whether it runs.

`crate::paths::main_checkout_config_path` names the one file that counts for every leaf above: the main checkout. When no main checkout can be found, `cwd` itself counts instead. The per-user global file still answers a leaf the main checkout does not set. Every reader of these leaves resolves through that one path function. They are `resolve_review_inputs`, the `agents_config` merge and merge-floor functions, `autonomy_policy::resolve_for_merge`, and the direct readers in `review_hold.rs`, `receipt_policy.rs`, and `review_policy.rs`. None of them can disagree.

The budget caps and `review.nudge` stay worktree-first, unchanged. So does `review.hold_ttl_minutes`. When a worktree's own file sets one of the main-checkout-only leaves anyway, fno names it once per process on stderr. The line names the key, the ignored file, and the file that counts instead.

`fno config get <key>` prints the resolved value on stdout and keeps provenance on stderr. For a leaf key, the `source:` line names the deciding file, the root used for the lookup, and the ordered candidates searched. A built-in default is reported as `source: default (no config file sets this key)` with the same searched-candidate receipt. Absence is therefore a searched result, not an unmeasured zero.

## Full schema

```toml
schema_version = 1   # required; currently only 1 is valid

# Root directory for all global state. Every paths.* below
# derives from this when not set explicitly.
state_dir = "~/.fno/"

# Per-project plans directory. Relative paths are anchored to the
# git repo root (or cwd if not in a git repo).
plans_dir = ".fno/plans/"   # the legacy default; unset it resolves to <space>/plans/
# A NEW plan doc refuses to save unless the resolved dir ends in a
# `plans` component: a template without the /plans segment (the old
# `internal/{project}` global) scattered plan docs at a vault root.

# Per-resource overrides. TOML has no null: OMIT a key to derive it from
# state_dir. Each line below names the default an omitted key resolves to.
[paths]
# briefs_dir      = ...   # default: <state_dir>/briefs/
# postmortems_dir = ...   # default: <state_dir>/postmortems/
# worktrees_base  = ...   # default: <state_dir>/spaces/worktrees/ (older checkouts under <state_dir>/worktrees/ stay readable)
# memory_dir      = ...   # default: <state_dir>/memory/
# hook_logs_dir   = ...   # default: <state_dir>/hook-logs/
# handoffs_dir    = ...   # default: <vault>/internal/{project}/handoffs/ when
#                         # obsidian.enabled, else <state_dir>/handoffs/<project>/
# spaces_dir      = ...   # default: <state_dir>/spaces/

[obsidian]
enabled = false   # set true to use the {vault} template variable
# vault = "/absolute/path/to/your/vault"

[project]
# id = "my-project"   # used by the {project} template variable;
                      # falls back to the git repo name

[backlog]
# Node-ID minting scheme. New backlog node IDs are minted as
# <id_prefix><hex> (e.g. fno-a3f9). Resolution is format-agnostic, so any
# node ID resolves regardless of the prefix/width it was minted under.
# id_prefix = "fno-"   # e.g. fno-, xy-; lowercase, <=7 chars, not cv-/fu-/tgt-.
                       # Set at `fno config setup`. An absent key defaults to x.
id_hex_width = 8       # hex chars in a minted id, 4-8. `fno config setup` writes 4;
                       # an absent key resolves to 8.
```

Unknown keys are ignored for forward compatibility, so a typo'd section or leaf sets nothing. `fno config doctor` names every unknown key it finds and the file that holds it. Glob characters (`*`, `?`, `[`) and paths longer than 4096 bytes are rejected at load time.

## Question and decision numbers

The graph database also holds `fno_numbers` and `fno_number_outbox`. A question or a decision takes its number as its id from `fno_numbers` on the store that counts. With `store.remote_url` set, that store is the primary. With no primary, it is this machine's graph.db.

`fno_number_outbox` holds what waited for an unreachable primary. The daemon beat empties it. A machine with no primary counts alone, so join the primary before you share numbers between machines.

## Environment variables

| Variable | Effect |
|----------|--------|
| `FNO_CONFIG` | Absolute path to a specific config.toml file. Overrides all path-based discovery. |
| `FNO_CACHE_HOME` | The cache class home (cargo build base, gh-facts, pr-status, pages, hook budgets). Default macOS `~/Library/Caches/fno`, Linux `$XDG_CACHE_HOME/fno`. |
| `FNO_DATA_HOME` | The data class home (binaries and installed release payloads). Default `~/.local/share/fno`. |
| `FNO_STATE_HOME` | The state class home (logs and files that live outside the config home). Default `~/.local/state/fno`. |
| `FNO_GLOBAL_SETTINGS_PATH` | Overrides the per-user global candidate (`~/.fno/config.toml`) without affecting the project-local candidate. Set to `/dev/null` to disable the global candidate entirely. Used by `tests/py/conftest.py` to keep unit tests isolated from the developer's real global config. Empty-string value is treated as unset. |
| `HOME` | Determines `~` expansion in path values. Set by the OS; override in tests only. |
| `FNO_REPO_ROOT` | Overrides `git rev-parse --show-toplevel` for tests and CI environments where git is unavailable. Scopes **project/config resolution only**, not events-schema resolution (the schema is compiled into `fno-agent`; see [architecture/schema-config-resolution.md](architecture/schema-config-resolution.md)). Do NOT export it from inside another repo: pinning it to the footnote checkout silently repoints `fno config get` at the wrong project. |

## Cache and logs homes

Only the default root (`~/.fno`) uses the machine's cache home and state home. Another state root keeps `<root>/cache` and `<root>/logs`. This keeps a test root or a project root away from your shared homes.

A writer always writes the home. A reader also reads the old path inside the root until the mover drains it. The mover waits until a cache entry is quiet for 6 hours. It leaves a link at `~/.fno/logs`, so an older launchd plist still writes to the right folder.

## Move and reverse

The daemon runs the mover at start. You can run it yourself.

| Command | Effect |
|---------|--------|
| `fno agent internal target state migrate` | Dry run. It prints the moves and writes nothing. |
| `fno agent internal target state migrate --apply` | Move what is ready. |
| `fno agent internal target state migrate --reverse <stamp>` | Dry run of a reverse. |
| `fno agent internal target state migrate --reverse <stamp> --apply` | Put back the moves of that stamp and hold those names. |
| `fno agent internal target state migrate <name> --apply` | Clear the hold on a name, then run a full pass. |

Each run that changes a file gets a stamp under `~/.fno/backups/state-root-migration/`. Its `manifest.json` lists every step. A reverse reads that list from the last step to the first. It refuses to overwrite a file, and it names both paths. It also refuses a published SQLite store, because you must roll a store back by hand.

A reverse writes `~/.fno/state/layout-hold.json` before its first move. Each later pass prints `held` for those names and leaves them in place.

On the default root, two settings stop the mover before any move, a reverse included. One is a template in `paths.cache_dir` or `paths.state_dir_local` with no env pin for that class. The other is an `FNO_CONFIG` that names a YAML file. The receipt names the key. Write the path out, or use a TOML file.

To go back to an older fno, do these steps in this order:

1. Stop the daemon.
2. List the stamps that hold a `manifest.json`. Do this before the first reverse.
3. Reverse only the stamps on that list with the new binary, newest first. A reverse writes a stamp of its own. Do not reverse that one.
4. Install the older binary.

The older binary cannot read a manifest, so it cannot do step 3. It also ignores holds. Its own mover can move those entries again.

## Template variables

Path values in `state_dir`, `plans_dir`, and the `paths.*` fields can contain template variables. The exceptions are `paths.cache_dir` and `paths.state_dir_local`, where the [mover](#move-and-reverse) refuses a template:

| Variable | Expands to | Requires |
|----------|-----------|---------|
| `{vault}` | The value of `obsidian.vault` | `obsidian.enabled: true` and `obsidian.vault` set |
| `{project}` | The value of `project.id`, or the git repo basename | `project.id` in settings OR a git repo at the project root |
| `{{` | Literal `{` | - |
| `}}` | Literal `}` | - |

Template variables are processed after `$VAR` shell expansion and before `~` expansion. An unknown `{foo}` raises an error at resolve time.

### Vault user example

```toml
schema_version = 1
plans_dir = "{vault}/fno/{project}/plans/"

[obsidian]
enabled = true
vault = "~/Documents/my-vault"

[project]
id = "my-project"
```

`plans_dir` resolves to `~/Documents/my-vault/footnote/my-project/plans/`.

### Fresh-install example (no Obsidian)

```toml
schema_version = 1
state_dir = "~/.fno/"
plans_dir = ".fno/plans/"

[obsidian]
enabled = false
```

All paths derive from `~/.fno/`. This is also what the first `fno` run writes.

## Lookup order for path resolution

For each configurable accessor call:

1. If its `config.paths.<key>` is set in settings, resolve that value.
2. Otherwise, derive from `state_dir`.
3. Apply `$VAR` expansion, template substitution, `~` expansion, then `Path.resolve()`.

`paths.graph_json()` is the stable store anchor at `<state_dir>/graph.json`; the live SQLite store is its `.db` sibling. It has no path override.

The anchor is the key for every path derived from the store: the lock (`graph.json.lock`), its queue, the keeper socket and the note journal. Every spelling of the store converges through `anchor_path` before `graph_lock_path` appends `.lock`. The spellings are the anchor, its `db/` twin and the legacy root name. All of them flock one file. The lockfile keeps the `graph.json.lock` name on purpose: an older binary that only knows the anchor spelling must share the same lock. Text a person reads names the `.db` store instead.

Under `FNO_TEST_HERMETIC=1`, state accessors reject a resolved path outside the test sandbox. The fence reuses the events `HermeticEscapeError` and allowed-root calculation. `locks_dir()` is the deliberate config-free exception.

Project-relative paths (`plans_dir`) anchor relative strings to the git repo root (or `FNO_REPO_ROOT` in tests).

## `fno config doctor` output

On a clean install:

```
[doctor] settings source: /Users/you/.fno/config.toml
[doctor] schema_version: 1
[doctor] state_dir: /Users/you/.fno

[doctor] OK; no suspicious paths detected.
```

When a suspicious path is found:

```
[doctor] settings source: /Users/you/.fno/config.toml
[doctor] schema_version: 1
[doctor] state_dir: /private/tmp/fno

[doctor] 1 suspicious path(s) detected:
  - state_dir = /private/tmp/fno: temp directory; data will not survive reboot

Set a durable path with 'fno config set <key> <path>'.
```

Suspicious patterns and their reasons:

| Pattern | Reason |
|---------|--------|
| `/tmp/`, `/var/tmp/`, `/private/tmp/` | Temp directory; data will not survive reboot |
| `~/Dropbox/` | Dropbox sync; conflicted copies on multi-machine setups |
| `~/iCloud/` | iCloud sync; conflicted copies on multi-machine setups |
| `~/Library/Mobile Documents/` | iCloud sync (macOS iCloud Drive path) |
| `~/OneDrive/` | OneDrive sync; conflicted copies on multi-machine setups |
| `.git/` | Git internal; may be cleaned by git gc |

## First-run config

On the first run after install, the CLI writes `~/.fno/config.toml` with built-in defaults. The sentinel `~/.fno/.path-migration-done` prevents a second write. To change a path afterwards, set its key with `fno config set`, or run `fno do wizard`.

## Deprecation pathway

Before the path-config substrate was introduced, hardcoded `~/.fno/` references were scattered across shell scripts and Python code. The resolver layer (`fno.paths`) is the migration target. Shell scripts use `fno config doctor --paths emit-shell` to source path variables. Python code imports `from fno import paths`.

If you find a script that still hardcodes `~/.fno/`, file an issue or use `FNO_CONFIG` to point it at the right file while the migration is underway.

## Testing isolation

Use `from fno.paths_testing import use_tmpdir` in pytest fixtures to isolate all path resolution under `tmp_path`:

```python
def test_my_feature(tmp_path, monkeypatch):
    from fno.paths_testing import use_tmpdir
    use_tmpdir(monkeypatch, tmp_path)
    # paths.graph_json() now resolves under tmp_path; real ~/.fno untouched
```

The helper writes a minimal `config.toml` and sets `FNO_CONFIG`. The settings cache keys on that declaration, so no cache clearing is needed.

### Sandbox a shell reproduction

`FNO_HOME` does not sandbox the backlog. Config `state_dir` decides where the graph lives. A store write under `FNO_HOME` that targets the default store (`~/.fno`) is refused. Writes to explicit graph paths and to the FNO_CONFIG store are served. To sandbox a shell reproduction, write a `config.toml` that holds `schema_version = 1` and `state_dir = "<tmp dir>"`, then export `FNO_CONFIG=<that file>`.

Confirm with a read before the first write: `fno backlog get <live node id>` must answer "No node matching". A read that returns the live node means the sandbox is not on. Do not write.

The pin is the whole config world. The Rust legs resolve their global-scope reads through `FNO_CONFIG` too: the store keys that decide the backlog share, the accounts records, the fleet owner. A machine global with `store.share_backlog = true` cannot sync a sandbox into the shared primary. An explicit `FNO_GLOBAL_SETTINGS_PATH` still relocates the global tier for the ops that own it. The sandbox config turning share on itself is honored. The graph follows the `state_dir` the sandbox config declares, so `FNO_GLOBAL_SETTINGS_PATH`, `FNO_GRAPH_JSON` and `FNO_STATE_DIR` exports are no longer part of this recipe. `scripts/ops/mux-demo-snapshot.sh` also sets `HOME`, so the mux sideline lists no real sessions.

For the full environment, `fno config project sandbox` owns that env table. `sandbox env <name>` prints the same shape as the recipe. That is the pinned config, the mux, agents, claims and spaces roots, the harness homes, the identity unsets, and the tool carries. `sandbox shell <name>` enters it. The hand-built recipe above stays for a bare `FNO_CONFIG` pin without the harness layer.

## Settings cache key

`fno.paths._settings_key` is what the settings-read door caller caches on, and it has two halves.

The declaration half: the four `FNO_` env overrides, `HOME`, and the resolved repo root (itself keyed on cwd and `FNO_REPO_ROOT`). Two calls whose declaration agrees read the same settings by construction, which is what retires any per-test cache-clearing registry.

The fingerprint half: a `(path, mtime_ns, size)` stat of every candidate file, the same triple the global merged-config read keyed on. The declaration alone never covered the file contents. A long-lived process filled that gap with a stale parse. A fresh `fno config get` always looked right while a worker kept serving the pre-edit model. An edit now changes the key and reparses on its own, with no invalidation protocol for writers to remember. Creating a candidate later also changes the key. A missing or unreadable candidate contributes nothing.

Two rules the implementation must keep. The key computation stats candidate locations directly, and the key runs on every settings read. It never shells out. The canonical candidate is read off the repo root's `.git` pointer file by plain IO, not from a fresh worktree listing.

Cost: keys vary with file mtimes. The receipt cache holds one entry per declaration the process used. An evicted declaration is simply re-collected on demand.
