# Detecting a stale installed `fno`

The `fno` on a developer's PATH is a snapshot, not a live repo view. The install is one Rust program in `~/.fno/install/bin`, `fno`, and the link `fno-agent` to it. It does not refresh alone. `fno update` replaces it. Commands added after the last install remain invisible to the deployed CLI. Previously, nothing detected that skew.

The concrete failure involved a new capture group. The `deferrals_captured` gate depended on an event from that group. Older installed CLIs lacked the subcommand. The documented invocation then failed with `No such command`. No event landed, so the documented path was unable to satisfy the gate.

<!-- docs-drift-ok -->
That group was reachable as both `fno backlog capture` and `fno backlog inbox` at the time. The duplicate `inbox` spelling has since been removed, and the surviving spelling is `capture`. The staleness failure is unchanged by that: it is about a deployed binary predating a command, not about which name the command has.

## `fno doctor` (detection)

`fno doctor` reports skew between the installed `fno` and a resolvable source checkout. It is **network-free**. When staleness or source-checkout lag is proven, it exits non-zero. Two independent signals, each degrading to `unknown` rather than crying wolf:

The resolved local source checkout is the comparison boundary. Doctor does not fetch or compare against remote state. A local checkout can therefore trail `origin/main`. Doctor reports that measured distance as a blocker so a binary fresh against stale source cannot authorize downstream verification. The `origin/main` value is the local remote-tracking ref, so it can itself need a fetch before the operator treats the distance as current.

`--fix` refuses while source-checkout sync is behind. Repairing from stale source cannot establish freshness.

- **Revision compare (high-signal).** `fno update` records source `git rev-parse HEAD` into `~/.fno/installed-rev` after a successful install. Source precedence is `--source`, `$FNO_SOURCE`, the main checkout of the repo the command runs in, `~/.fno/source-path`, then well-known paths. `doctor` reads and compares source HEAD. A marker behind source means stale. An absent marker means "rev unknown" and falls back to the probe.
- **Capability probe (always available).** Runs `fno backlog capture --help` (the capture-tier command, formerly named `backlog inbox`) against the installed CLI. A `No such command` failure proves the command is missing regardless of any marker. The probe outcome is a three-valued `present | missing | unknown` so a "could not probe" result can never be conflated with "proven missing".

The source-checkout sync field is independent of installed-binary freshness. `source_checkout_sync.status` is `current`, `behind`, or `unknown`. A `behind` result carries the positive `behind` commit count plus both heads. Unknown source-sync evidence never invents a distance or changes the binary freshness fields.

## Update source eligibility: the source-pin gate

Source selection is itself a freshness hazard. The resolution cache stored a bare path. A linked worktree whose HEAD had diverged from the remote default branch was measured installing machine-wide twice (2026-09-09 and 2026-09-13). Every later `fno update` re-installed that branch. The stale pin and the pin-relative freshness check were self-consistent and permanently wrong.

The whole decision is now native, in `crates/fno-agent/src/runtime/source_pin.rs`, served by the hidden `fno agent internal evals source-pin resolve|record|sync` command. The `fno` front door (`crates/fno/src/install/doctor_update.rs`, `crates/fno/src/checks/doctor/`) is transport only. It assembles the precedence inputs (`--source`, `$FNO_SOURCE`, the `~/.fno/source-path` cache, the fixed candidates). Then it parses the JSON answer and renders it. `fno-agent` adds one input itself. It is the main checkout that owns the process cwd, found with `paths::canonical_repo_root`. The precedence ORDER, package-identity validation, worktree classification (main checkout / linked worktree / non-git), live ancestry evidence, and the allow/refuse decision all live in `fno-agent`. A pre-`source-pin` helper fails update closed with the repair named. It never falls back to the unsafe cache path.

- An implicit linked-worktree pick must prove its HEAD is an ancestor of the local remote-default ref (`refs/remotes/origin/HEAD`, else `origin/main`). Otherwise update refuses before any install or pin write. Unprovable ancestry refuses too, naming the failed instrument.
- An implicit main-checkout pick must prove the same ancestry. A proven non-ancestor refuses. That is the canonical checkout after a pull merged a ref origin never merged. The post-merge sync's update then fails and nothing installs. A main checkout whose ancestry cannot be proven keeps installing, as before.
- A run from inside an fno repo resolves that repo's main checkout before the cache, from a linked worktree too. The post-merge sync and the stale-build repair both run from the canonical checkout. So they install main even after the cache names a reaped or stale worktree. The cache answers only a run from outside any fno checkout.
- Package identity is proven at resolve time. A candidate is the `cli/` of a checkout whose `crates/fno/Cargo.toml` carries `[package] name = "fno"`. The Python package marker the old tree carried no longer counts.
- An explicit `--source` stays the one escape hatch. It is accepted with a warning naming path, branch or detached state, and both heads. `$FNO_SOURCE` alone never bypasses the refusal.
- Non-git packaged candidates keep their existing behavior.
- `record` atomically maintains BOTH pins. One is the legacy `source-path` file, kept for rollback. The other is the versioned companion `~/.fno/source-pin.json` with schema, timestamp, origin, worktree kind, branch, both heads, and eligibility. The companion is provenance only. Eligibility is always re-proven live.
- `sync` serves doctor's `source_checkout_sync` fields from the same probes, so no second ancestry classifier exists in the front door.
- `resolve` reuses that same `sync` probe to carry `behind` and a one-line `guidance` in its answer. update --check and the sideline menu surface both. When the source is behind origin, neither reader says current. The guidance names the distance and the sync command. The menu shows `source N behind origin`. An install prints the distance warning. A current or divergent source carries no `behind`.

`fno doctor` prints the deployed build commit beside the source checkout, so the lag this gate prevents is visible without probing binaries by hand.

The hidden `fno doctor plugin-file <active-skill-path>` diagnostic compares the active `skills/<name>/SKILL.md` bytes with the matching source file. When both files are readable, it reports `PLUGIN_FILE_FRESH`, `PLUGIN_FILE_STALE`, or `PLUGIN_FILE_UNKNOWN` with SHA-256 values. It exits 0, 3, or 4 respectively. When the active skill is stale, review warns with both digests and continues. A proven stale Claude cache names `claude plugin update fno@fno`, session restart, and the fact that `fno update` does not refresh the Claude plugin registry.

Review instructions run this diagnostic before argument routing. A stale or unknown result warns and allows the review to continue. The warning records the active and source digests for a stale result.

For the Rust side, `doctor` reports which `fno-agent` binary `auto` mode resolves (`~/.fno/install/bin` or `~/.cargo/bin`). It proves Rust staleness from the binary's embedded `crates_rev` compared with the source `crates/` tip. A missing binary, unknown revision, or unknown source tip degrades to `unknown`, never false `fresh`. Proven Rust staleness sets the overall status to `stale` and exits 1.

If `fno-app` sits in the same cargo bin directory, `doctor` also reports the desktop app. `fno-app version --json` prints the `crates_rev` of the fno library it links, so the app row compares with the same source `crates/` tip. If the revisions differ, the app row reads `component fno-app: stale` with both revisions. An app built before `version --json` existed reads stale too, because it does not report a revision. The line names the repair, `cargo install --path <source>/crates/fno-app --bins`. `fno update` does not install the app. So the row is advisory: it never changes the status, the exit code, or what `--fix` runs. If that directory holds no `fno-app`, no row appears. A `.app` bundle updates itself from the `fno-app-v*` release feed, and doctor does not read it.

Plus an advisory **mux front-door** check: now that the Rust mux binary (`crates/fno`) is meant to own `fno` on PATH, `doctor` reports whether it does. `mux_front_door` is `active` (mux cargo-installed and `fno` on PATH resolves to it), `shadowed` (installed but another `fno`, or nothing, wins PATH), or `not-installed`. It never changes the status or exit code. A front-door setup problem is distinct from source-vs-installed staleness.

Flags: `--json` emits one stdout object and sends human text to stderr. The object carries status, revision, binary, mux-front-door, and source-checkout sync fields. On proven staleness, `--fix` runs `fno update`. Under `--json`, `--fix` performs no repair and prints a skip message. `--source` overrides the source checkout.

```bash
fno doctor            # human verdict; exit non-zero on proven staleness or source lag
fno doctor --json     # machine verdict for an LLM caller
fno doctor --fix      # run `fno update` if the install is stale
```

## The `installed-rev` marker

`fno update` writes the marker only after a **successful** install. Failed or partial updates write no marker. A temporary file plus rename makes the write atomic, so concurrent `fno doctor` reads cannot see torn values. The write runs only after the Rust leg and its post-deploy verify succeed.

## Rust freshness: the binary self-reports

Both `fno update`'s Rust-leg gate and `fno doctor`'s Rust verdict interrogate the installed binary itself, not a marker file. Every `fno-agent` build bakes in (via `crates/fno-agent/build.rs`, surfaced by `fno-agent version --json`):

- `crates_rev` - the last commit touching `crates/` at the built HEAD. This is the freshness signal, and it is true for ANY install path, including a bare `cargo install` outside `fno update`.
- `git_rev` - the full HEAD the binary was built at (build provenance only).
- `dirty` - whether the working tree was dirty at build time.

If the installed `crates_rev` matches source and the build is clean, the **`fno update` gate** skips `cargo install`. The gate also reads the source crate's `[[bin]]` inventory. A bin the crate defines but the install dir lacks is a missing component. That gap deploys the tarball to fill the inventory instead of calling the install fresh. A missing binary, failed `version --json`, unknown revision, or dirty build triggers a rebuild. After rebuilding, update verifies the deployed binary. A remaining `crates_rev` mismatch halts the update. This catches stale artifacts and installs outside the runtime's resolved root. The old marker gate hid this lie: the marker was fresh while the binary was stale.

**Pair sync:** The two bins must share one build in every install location. They are `fno-agent` and the `fno` image, and the daemon and worker lanes ride the image at their nested argv, resolved through the `lane.rs` ladder. On rebuilt and fresh paths, update atomically copies the pair into every OTHER live location already hosting one member. It never seeds new locations and halts on unwritable ones. The fresh path lets an interrupted prior run converge later. A missing image surfaces as `DaemonBinMissing`, which names `fno update` and `FNO_AGENT_DAEMON_BIN` as fixes.

**`fno doctor` verdict:** `rust_source_rev` is the last commit touching `crates/`. The binary's `crates_rev` becomes `rust_installed_rev`. With a cargo binary and both revisions known, the verdict compares them. A mismatch sets `rust_stale: true`. `git_rev` is labeled build provenance and is never compared with source. Therefore, "rust bins fresh" cannot coexist with a mismatch. A commit outside `crates/` after the last `crates/` change is not a mismatch.

**Legacy `~/.fno/installed-rust-rev` marker:** update still writes it as an inert breadcrumb, but NO freshness verdict reads it anymore. Both consumers read the binary's embedded `crates_rev` instead, which is correct for a bare `cargo install` that the marker never tracked.

**`fno update` Rust leg gating table:**

| Condition | Rust leg runs? |
|-----------|----------------|
| `--rust` flag present (force / first-install) | always (rebuild + post-deploy verify) |
| `--no-rust` flag present | never |
| auto: binary self-reports `crates_rev` == source AND not dirty | no (fresh; still syncs the triad to other live locations) |
| auto: binary stale / dirty / unparseable / absent | yes (download the CI build, else rebuild; then verify) |
| auto: no CI build and cargo not on PATH | warn and skip the Rust leg |

On cargo failure the Rust leg warns rather than aborting the entire update. A post-deploy verify mismatch or triad-sync failure halts update. A silently stale or split deploy is the outage class this section prevents.

`fno update --rust / --no-rust` let you force or skip the Rust leg explicitly. `--published` installs the newest published rev (below).

**Download first, compile last.** An update finishes in 60 seconds. A local `cargo install` of `fno-agent` ran 2 hours at load 297, so the Rust leg downloads before it compiles. On each main merge that touches `crates/`, `.github/workflows/main-binaries.yml` builds `fno` and packages it with the link `fno-agent` per platform. It uploads them to the rolling `bin-cache` pre-release as `fno-bin-<crates_rev>-<platform>.tar.gz`, beside a `.sha256` file. The key is the `crates/` subtree rev, the same rev the verdict compares. The update fetches the tarball for its source rev and checks the digest. The swap lands every file the tarball carries. `fno` and `fno-agent` are the required core, not the whole list. An updater from before the link copies through it and leaves two full programs. The first `pr-watch refresh` after that update joins them again. An older tarball holds two programs, and they replace the link. A copy failure leaves the old set whole. Then the usual post-deploy verify runs. `FNO_RELEASE_REPO` names a fork that publishes its own `bin-cache`.

A merge that changes `crates/` has no tarball until its CI build lands, 20 to 25 minutes later. An update in that window never compiles a merged rev. It installs the newest published build. A build already installed waits. A build git proves older than the installed one never installs. The refusal blocks the drift-gated restart seating the daemon on older bytes. The arm hit exactly that on 2026-10-22: bins moved from e1fb4bc5ca back to 688197448d. An ordering git cannot prove refuses the install too. The update finds the newest build in `fno-bin-latest.txt`, a `bin-cache` asset with one `<rev> <platform>` line per tarball. The workflow uploads it after the tarballs. The update reads it through the `releases/download` URL, which GitHub does not rate limit. There is no fallback. Branch builds upload to `bin-cache` under the same names, so the newest upload can be unmerged code. When the manifest cannot be read, update names it, installs no newest build and says to run `fno update` again. `--published` with no rev refuses the same way. A burst of `crates/` merges cancels the older builds in flight. Only the newest main head builds. Only a rev CI never builds (a local commit off `origin/main`) runs `cargo install`. `cargo install` skips the checkout's `.cargo/config.toml`, so update sets `RUSTC_WRAPPER` to the admission wrapper, and the compile takes the `build:cargo` slot.

**The plugin restage follows the Rust leg.** Update has one half now: the binaries. After the Rust leg it runs `fno agent internal pr watch refresh` and restages the plugin. The stage holds skills, hooks and scripts, and none of them is compiled. Their text still calls commands of the binary, so the stage and the binary carry one `crates/` rev. When the Rust leg proves the binary current with the source, the stage comes from the source. Otherwise update reads the commit that `fno-agent` reports. Then it stages from the newest commit with the same `crates/` rev, checked out at `~/.fno/install/last-green`. That covers a fallback to an older published build, a wait for CI, and `--no-rust`. If the source checkout holds no such commit, update keeps the plugin and the codex copy. One warning line names both commits and the reason.

**`--published` installs the newest published rev.** This flag is for local dev only. It never touches the release channel. `--no-restart` leaves the running daemon on its old build. The daemon's own self-update passes it, so it can record the restart before it starts one. When the source's `crates/` rev has no tarball yet, update reads the newest published rev. Then it walks the source's first-parent line for the newest commit that carries that `crates/` rev. Every commit from that `crates/` change up to the next one runs on the same bins. The update checks that commit out, detached, in its own worktree at `~/.fno/install/last-green`. Then it installs the Rust bins and the plugin stage from that worktree. The developer's checkout does not move. The run exits 0 and names the rev on its last line. The installed-rev marker records that rev, so `fno doctor` still shows the gap to the source tip. If the source rev is already published, the flag changes nothing. If the published rev is not within the last 50 `crates/` changes on the line, update refuses and names the rev.

`fno update --published <rev>` pins one exact build. The rev can be any commit, and an older one is allowed. Update reads that commit's `crates/` rev and checks that CI published its tarball. If no tarball exists, update refuses and names the rev. Otherwise it installs from that commit the same way. If the pin is older than the installed rev, the run prints `moved back from the installed rev <rev>`.

**The post-merge sync fires after the build, not at the merge.** First the sync reads the `crates/` rev at the upstream head. Its pull lands there. A cancelled middle build never publishes the merge's own rev, so a wait on that rev runs to the bound. Then the sync asks `bin-cache` for the digest of that rev, before it runs `post_merge.sync_command`. Until the digest answers 200, nothing runs and the merge's marker stays unwritten, so the catch-up sweep re-runs the sync. When the build lands, the whole chain runs, update leg included. The wait is bounded at 60 minutes from the first merge still waiting, so a run of `crates/` merges cannot starve the pull. If the bound passes or the probe cannot answer, the chain runs without its update leg. `cargo install` legs always drop.

**A sync without its update leg leaves a lag note.** The update leg can drop. Even then, the sync marks the merge, so the catch-up sweep never retries it. The sync now writes `.fno/post-merge-install-lag` in the canonical checkout, naming the PR. A later sync that runs with a published build deletes the note. While the note exists, the post-merge staleness verdict reads `stale`, and `fno doctor` prints the PR and the repair, `fno update`.

A second update joins the first. It names the running pid, waits for it to exit, and exits with that run's journaled result. An update that runs past 60 seconds still installs, but exits 1 with a failed step `the 60s budget (took Ns)`.

## An install hold stops unattended updates

A lead or the user can stop every unattended install on a machine. The hold is a decision under the subject `install-hold`, and it needs an end: a date, or a node that closes.

```bash
fno inbox decide install-hold "Wait for the codex fix" --authority role --expiry node:<id> --audience internal --why "<goal>"
fno backlog decide-retract install-hold --reason "The fix is live"
```

`fno update` reads the hold once, before it changes anything. The daemon, an agent session and a script stop there with exit 1. A person at a terminal sees the hold, and the update runs. `--force` does not override a hold for an agent.

If the hold cannot be read, only a person's update runs. The `merged_not_live` tick says `install_hold` and names the hold, or says `install_hold_unreadable` and names the error. After the lift, its next tick can install.

Only a lead or the user sets or lifts a hold. Only the user lifts a hold that the user set. A hold does not stop an install that already runs, and it does not stop a restart. `--adopt` does not read the hold, because the first install uses it.

## No gate runs the update

No gate invokes `fno update`. Auto-fixing mid-gate can re-exec the CLI during a stop-hook check and risk a reinstall loop. Therefore, `--fix` is the only path that runs `fno update`. It preserves update's refusal during an `IN_PROGRESS` target session.

## Surfacing staleness inside a running mux

`fno doctor` answers whether the installed CLI is stale. It never reaches an operator sitting inside a mux session rather than a terminal running `doctor` in another pane. `fno update --check --json` is the **single resolver** for that surface. It answers a related but distinct question: not just whether an update is waiting, but what running it costs right now. The mux TUI (`crates/fno/src/ui/client.rs`) renders that answer. The TUI computes nothing itself: no staleness logic, no wire comparison, no shell counting lives in Rust. It runs the CLI probe off its UI loop, an async subprocess mirroring the existing Connections-modal read. It parses the JSON and folds it into a sideline-menu row and an overlay.

The one input `doctor` lacks is whether an update breaks the live mux **wire protocol**. A server whose wire is below `MIN_COMPAT_PROTO` rejects the handshake outright. `update_readiness` (in `crates/fno/src/install/doctor_update.rs`) reads the running server's own gate rather than the source consts. Each live row's `stale` verdict comes from `fno mux ls --json` and is `SessionRow::wire_stale` in `crates/fno/src/mux/mux_cli.rs`. A stale row, a missing wire verdict, or a server newer than the source all read as a wire bump. The newer-than-source case guards a downgrade: the older installed binary's equality gate refuses the running newer server. A pane-less stale-wire server is auto-restarted. A server with live panes is reported and spared unless the operator passes `fno restart --mux`. A forced restart runs the shared kill selector in the Rust mux leg, and its receipt names the panes preserved and the shells ended. A compatible wire means the shells survive a plain `fno update` and reattach.

Guidance names `fno restart` for pane-less wire skew. When the operator accepts ending live panes, it names `fno restart --mux`. It names `fno mux kill-server` for a wedged server a plain restart cannot reach. `kill-server` no longer depends only on the control channel it exists to recover from. It escalates through SIGTERM then SIGKILL, using a pid sidecar the server writes at bind. That makes it work in the wedged or wire-rejecting case an operator reaches for it. Every operator surface (`mux ls`, the attach error, `restart.py`) names this escalation, not a manual kill.

Every input degrades independently rather than failing the whole probe. A missing `fno mux ls`, an unreadable `proto.rs`, or a failing `fno agent session list` each name themselves in a `degraded` field. An unknown wire status is always treated as a bump, so the guidance line never claims shells survive on evidence the resolver lacks. `fno update --check` never installs anything and always exits 0. Readiness is data, not a verdict.

```bash
fno update --check --json   # the one resolver, the mux TUI's only consumer
```

## Component convergence: proving rather than reporting

A "fresh" verdict once rested on one instrument per surface: a marker for the old Python tool, the client binary's rev for all of Rust. The August 2026 skew incident broke both assumptions. A cache-hit reinstall renewed the marker while shipping old bytes, and four cargo binaries drifted while the client's rev check saw only the client.

The classification is now native. `crates/fno-agent/src/spawn/component_update.rs` owns the verdict table. Each verdict carries the expected and observed revision, the executable path, a named instrument failure, and a repair command. Status is Fresh, Updated, Stale, Missing, Failed or Unknown. The hidden `fno agent internal evals component-verdict` command serves it. The front door is the transport: `crates/fno/src/install/doctor_update.rs` sends the probe request and renders the rows.

Convergence is strict. A no-op success or an attempted build proves nothing. Every component must show a post-effect probe matching the expected revision. A repair that lands nothing is Failed, never fresh. A probe that cannot answer is Unknown with the named instrument, never collapsed into fresh or missing.

Two consumers read the same verdict:

- `fno update` gates its outcomes on it. The fresh-triad fast path classifies the triad and the mux front door after any repair. A component that did not converge downgrades the outcome to `partial`, with rows naming the repair command. A failed cargo rebuild renders the same evidence.
- `fno doctor` probes every component on every run. All fresh prints one summary line. Anything else renders per component. A proven-stale sibling beside a fresh client widens `rust_stale`, so `--fix` repairs it.

## The Claude plugin stage

When the install is a directory marketplace, Claude does not copy the footnote plugin into its own cache. It executes hooks and skills straight from `~/.fno/install/plugin-stage/fno`. A restage of that directory IS the deploy for every Claude session on the machine. The previous `~/.fno/plugin-stage` remains readable during migration. The first restage builds both paths, repoints configured harnesses, primes `install/plugin-root`, and records `install/plugin-stage/.legacy-flip.at`. If no pre-flip harness process remains, the process reading succeeds, and no harness config names the old path, later restages remove the legacy stage. Unknown process readings keep it.

Whenever either stage directory exists, `fno update` now restages it after a successful install. `fno agent internal harness plugin-install --restage --source <checkout>` is the deploy command it chains. On a machine that never set up the directory marketplace, restage rebuilds nothing. The rebuild swaps by rename, so a live session never sees a half-built tree. Hook scripts the old stage's config references are carried forward, so pre-restage sessions keep their Bash. Codex keeps its own copy of the stage. It re-copies that copy only on a forced converge at an unchanged version. When codex's dev channel is installed, the update also forces `fno config plugin install codex --source <the same source>` to converge its local copy. Every plugin-install form without `--source` builds from the pinned checkout, else the current folder.

`fno agent internal harness plugin-install --check [--json]` is the drift verdict: one byte comparison of the stage against the source checkout's HEAD. Exit 0 is fresh or absent, 3 is stale, 4 is unknown. When the install registry carries no `gitCommitSha`, `fno doctor` runs that check and exits 1 on a stale stage. The report names the differing and missing counts with a sample. It also counts the drift per top-level directory (`skills 3, hooks 1`), so a reader sees at once whether the gap touches what sessions execute. Each build writes `.fno-stage.json` into the stage with the source HEAD and the build time. The check reads it back and names the rev the stage was built from and how many commits it trails. A stage built before the stamp existed reports the groups alone. When the check cannot run at all, doctor prints why instead of saying nothing. For the live stage, the repair is `fno update`. The install command stages the source tip whatever the binary is, so it can make a mixed pair.

**A mixed pair is its own finding.** A stage at the source tip reads fresh, whatever binary runs beside it. An older binary can lack a command that the scripts call. The check compares the `crates/` rev of the stage's commit with the rev the binary was built from. When they differ, `fno doctor` prints a blocker that names both commits.

## The Codex plugin cache: what a refresh costs and what keeps trust

A Codex app-server checks each git marketplace for a new commit on every start, and any new commit on `main` counts, related or not. Codex then reinstalls the plugin with a fresh `git clone`, even at the same version. The old catalog shape pinned the whole repository, so every such clone carried fresh `.git` bytes. The fingerprint Codex hashes to decide hook trust covers that whole folder. A changed `.git` alone flipped every hook from `trusted` to `modified`, with no change to a single skill or hook file.

The catalog now pins a `git-subdir` folder built by `scripts/release/build-plugin-payload.sh`. It carries no `.git` and no Rust source, only what a session loads. Of `docs/` it carries only the pages that a shipped skill, hook, agent or command names. If a named page does not exist, the build refuses. A refresh's fresh clone of that folder is byte-identical whenever the payload tree itself is unchanged. The fingerprint is then unchanged too, so a refresh triggered by unrelated commits on `main` leaves every hook `trusted`. The fingerprint covers the whole folder. A real change to one hook's command flips every hook to `modified`, not only that one. Codex asks for approval again before running any of them.

`fno`'s own update of the live Codex copy is a second writer into that same cache. It is tracked separately in `crates/fno-agent/src/runtime/codex_converge.rs`. That update copies the live version folder aside during its own converge, rather than moving it. A hook can fire in the gap between `fno update` dropping its old cache and Codex materializing the new one. It still finds a complete, trusted copy in place.

## Which copy a running session loads

A machine can host several full copies of the footnote plugin tree, and they drift apart silently. A running Claude session loads the marketplace root recorded in `~/.claude/plugins/known_marketplaces.json`. The dev stage records it under `fno-dev`, the GitHub release under `fno`, and an install from before the rename under `footnote`. Its `source.source` reads `directory` (or `file`). A local marketplace is loaded in place, where it sits. That recorded path IS the live root, and in the standard install it is `~/.fno/install/plugin-stage/fno`. `fno agent internal harness plugin-install --check` with no `--stage` enumerates every copy: marketplace, registry, orphan. It byte-checks each against source HEAD, marks the live root, and exits on the worst status.

`installed_plugins.json` records an `installPath` under `~/.claude/plugins/cache/footnote`, and `claude plugin list --json` echoes it. That record is stale metadata, not the load path. The reproducible probe settles it on any machine. From a directory outside any footnote checkout, run `claude -p 'list your fno: subagent types'`. A fresh headless session then lists an agent that only one candidate tree defines. At the time of writing that agent is `fno:architect`, defined in `agents/architect.md`. The tree that carries that file is the tree the harness loaded.

The removal guard reads the marketplace shape, not the harness version. If a future Claude Code loads a local marketplace by copying it into the cache, the guard reads wrong: removal then deletes the loaded tree. The doctor lane survives that change, because it reports every root whatever the shape. The ceiling is stated here rather than hidden.

The install can succeed on a local marketplace whose cache is not the live root. The install command then removes the unused copies at `~/.claude/plugins/cache/fno-dev`, `cache/fno` and the pre-rename `cache/footnote`. A cache that `installed_plugins.json` registers, such as the GitHub `fno@fno` install, always stays. The removal is reversible. If the marketplace shape changes back, the install command recreates the cache from the stage.

## Locked decisions

1. `fno doctor` is the primary mechanism, not reinstall-on-ship. Detection plus explicit repair beats implicit mutation that races a running pipeline.
2. Detection is network-free: local git refs + local command trees, no registry calls. No source checkout or unreadable `origin/main` yields `unknown`. It never invents a distance or false `stale`.
3. The gate path instructs, it never executes the fix.
4. Rust freshness requires a cargo binary, embedded `crates_rev`, source `crates/` tip, and a clean build. When these are known, `doctor` compares the embedded revision with the source tip. A mismatch proves Rust staleness. Missing evidence yields `unknown`. `doctor` still reports the resolved binary.
5. The `installed-rev` marker is written only after a successful install. Absence means "rev unknown", never "fresh".
6. `fno update --check --json` is the single resolver for mux update readiness. The TUI renders it and computes nothing. Guidance routes restart recovery through `fno restart --mux` only, never `fno mux kill-server` (that routing fix is tracked separately). A command guaranteed to fail in the case it is offered for is worse than no guidance.

Implementation: `crates/fno/src/checks/doctor/`, `crates/fno/src/install/doctor_update.rs`, `crates/fno-agent/src/runtime/restart_run.rs`, `crates/fno/src/ui/client.rs`, `crates/fno/src/mux/mux_cli.rs`, `crates/fno-agent/src/spawn/component_update.rs`.

## Running processes: what restart reaches

Binary freshness is half the picture. A rebuilt binary says nothing about the processes already running the old one. The census answers the question per process: is this running fno process an older build than the binary it was launched from?

`update.running_components()` (read by `fno doctor` and by `fno update --check`) walks every long-lived process and returns one row each:

| component | on_restart | survives |
|---|---|---|
| daemon | restarts | workers and panes |
| store-keeper | cycles; the next read respawns it | the graph on disk |
| mux-server with panes | kept; only `--mux` replaces it, ending N shells | N panes |
| pane-keeper, thread-keeper | kept | its pane; current only when that pane ends |
| codex-app-server | safe upgrade only through the session-preserving transaction | threads survive the daemon swap |

Each row carries `component`, `pid`, `name`, `exe`, `started_at`, `verdict` (`current` / `stale` / `unknown`), `evidence`, `on_restart`, and `survives`. A probe that cannot decide reads `unknown` with the failure named in `evidence`, never `current`.

There are two classifier sources, and no third rule.

1. Build self-report. `drift.rs:self_drift` compares a startup fingerprint against the process's own executable path, recomputed live. The keeper's Identify reply carries `build` (path, mtime, size) and `drift`. `fno agent session status --json` carries `drift` the same way. Evidence reads `build self-report`.
2. Start time. A keeper built before the self-report shipped answers no `drift` key. The mux server cannot call drift.rs at all, because crates/fno does not depend on fno-agent. The census reads the mux pid from the `fno mux ls --json` Live row. For these rows, the classifier is `_started_before_rewrite`: the process started before its executable was written, so the row reads `stale`. Evidence reads `predates build self-report`.

When crates/fno can depend on fno-agent and every Identify carries `drift`, the second classifier retires. Until then it is the only reading those processes can give. It errs in one direction only: a process started after a rewrite reads `current`, which a same-second rebuild can fool.

`fno restart` reaches the daemon (terminate, escalate, verify), every stale store keeper (Shutdown + respawn, one per socket), and pane-less stale-wire mux servers. It never reaches a pane keeper, because cycling one can only end its pane, and surviving a restart is the pane keeper's whole purpose. A stale pane keeper is reported as kept. The census rows are the split, and no surface says "everything restarts" and "panes are kept" in one sentence.

When the running daemon reads `drifted` after the triad sync, `fno update` chains `fno restart --if-drifted`, and never the mux leg.

## The Codex app-server: health and readiness are different axes

`is_healthy` answers "is a daemon alive and answering initialize". Readiness answers a different question: is that daemon the version the installed CLI starts? The two never substitute for each other. A symlink moved to 0.154.0 does not change PID 27454's 0.153.4 executable.

`crates/fno-agent/src/spawn/codex_daemon_readiness.rs` owns the readiness snapshot. It carries `healthy`, pid, start token, endpoint, `CODEX_HOME`, the installed CLI version (`codex --version`), the live version, and a `verdict` of `current`, `stale`, `ahead`, or `unknown`.

The live version needs TWO agreeing positive readings. One is the initialize response's server info. The other is the vendor `codex app-server daemon version` command as a positive control. Disagreeing or unreadable readers read `unknown`, never `current`. A socket or pid answer alone is never evidence of a version.

The census emits one `codex-app-server` row from this single owner. A healthy daemon on an older version reads healthy + `stale`, never healthy alone. `fno agent fleet census --json` exposes it beside the daemon, keeper, and mux rows.

When `restart` handles the daemon, the row's `on_restart` field carries the upgrade stance. A stale daemon upgrades only through the session-preserving transaction, never a bare daemon kill. The transaction itself is wave 7's `codex_daemon_upgrade.rs`.


## One install mode per machine

`fno update` runs a census of every directory hosting the front door or a triad member. The candidates are the uv tool dir, the install bin, the cargo bin, and every PATH dir. Each site gets a best-effort mode from location, the `install/channel` marker, and the front door's symlink target. The modes are `cargo`, `release`, `source`, `wheel`, `wiring`, or `stray`. A `release` site is the install bin under a `binary` channel marker. `wiring` is a symlink into another site: links, never an independent root. `stray` is a copied binary in an unknown PATH dir, the classic shadow. One independent root admits the update. More than one refuses, naming every site (path, mode, hosted names, self-reported version and rev, PATH winner), with `--force` in every refusal. `--check` stays read-only: the readiness payload carries `install_sites` and `mixed_install` instead of a refusal.

## A release never installs over a proven-newer build

The release arm's semver guard read the running binary's compiled version. A source build never bumps that version per commit, so main at 0.4.5 can be newer code than release 0.4.7. The release arm now also reads the `installed-rev` marker. It orders the candidate release against that build in the resolvable checkout. Older refuses. The same commit admits, since that is a same-rev reinstall. Anything git cannot prove refuses to guess, fail closed like the source path's published arm. A version-shaped marker compares by semver. Every refusal names `--force` as the escape.
