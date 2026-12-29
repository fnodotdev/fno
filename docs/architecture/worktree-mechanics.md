# Worktree mechanics

The placement contract lives in this file now. The [Placement](#placement) section below is the authority on where worktrees go, policy precedence, and the forbidden locations. It moved out of the deleted preamble file so every harness reads the same contract through the rule engine at the `git worktree add` decision point (`.fno-rules/rules.toml`). This file is also the authority on the machinery.

When you edit the hook, remove or prune a worktree, or trace why a location gate fired, read this first.

## Placement

The single place saying where git worktrees go and what to do after creating one. Skill defaults that place them elsewhere lose to this rule.

The placement rule fires as context. The project rule `worktree-first` (`.fno-rules/rules.toml`) informs at every `git worktree add` and at pre-tool writes under `.claude/worktrees/`. The contract thus reaches a harness that never loaded any preamble. The rule is an inform, never a block. An explicit in-conversation user request for a different path outranks the rule. Project state resolves through the repo's space regardless of worktree. Do not solicit overrides. <!-- doc-claims-ok: a harness-owned path, not tracked -->

**The worktree root is config-driven via `config.paths.worktrees_base`. Set nothing and the defaults work.**

- **Unset (OSS-neutral default):** harness-native `<repo>/.claude/worktrees/<name>` (gitignored, search-clean). No config needed. Where the external allocator is the default (a harness with no native transition), worktrees land at `<state_dir>/spaces/worktrees/<repo>/<name>`. Checkouts already under the older `<state_dir>/worktrees` base stay listed, allowed and reaped. Nothing moves them.
- **`config.paths.worktrees_base: <dir>`:** worktrees land at `<dir>/<repo>/<name>` (`<repo>` = the checkout's base name).
- **`worktree.use_conductor_canonical: true` is DEPRECATED:** acts as `worktrees_base = ~/conductor/workspaces`. Prefer `worktrees_base`.
- Cargo output lives in TWO places per checkout. Final binaries sit in `crates/*/target`. Intermediates land in the fno build base (`paths.cargo_targets_base`, default `<cache home>/cargo-build`). With the env unset: `~/.cargo/build`. Lane `cargo_build_dirs` sweeps both hourly for every repo on the base, by `CACHEDIR.TAG`, base and member fingerprint, never by name. Never name-match target dirs: `cli/src/fno/target`, `skills/target`, and `tests/target` are source dirs. A 2026-09-02 name-based sweep deleted 66 across 26 worktrees.

Add first, enter by path, then run the setup script from inside:

```bash
git worktree add <location>/<name> -b <name> origin/main
# then EnterWorktree with that path, then from inside it:
bash scripts/setup/setup-worktree.sh
```

**`EnterWorktree` by NAME fails here**: name-only defers and the caller hard-fails with no worktree. So add first, enter by path. Any path in `git worktree list` is enterable, and a `/target` cold-start reads it from the `fno do target start` receipt. A shell `cd` will not do. It does not persist across tool calls.

Setup links shared state from canonical: vault symlink, gitignored `.claude/` subdirs, harness config roots. It warns and skips real files. Tracked files come from git checkout.

Per-project policy precedence: per-project `work.workspaces.<slug>.projects[].worktree` > global `config.worktree.policy` > built-in `harness-native`.

- **`never`** - launch in place on the canonical checkout (for projects whose tree IS the product, e.g. an Obsidian vault). ensure prints the repo root and exits 0. Callers skip `setup-worktree.sh`. The location gate treats the protected branch as `ok`.
- **`harness-native`** (both keys unset) - the harness's own location: claude lands at `<repo>/.claude/worktrees/<name>`. Codex Desktop uses `/worktree` or **Hand off -> Worktree**. A harness with no native transition degrades to `~/.fno/spaces/worktrees`. Ensure needs `--harness` and never guesses. An explicit `paths.worktrees_base` degrades `harness-native` to `external`: the key alone relocates.
- **`external`** - fno-managed at `<worktrees_base>/<repo>/<name>`.

The per-project policy outranks the global `worktree.policy` key ("conductor" is a base value, not a policy value). A parse error or out-of-enum value REFUSES creation (fail closed): ensure exits non-zero with empty stdout, so the caller holds.

Both creation paths honor `never`, the hook resolving it through `fno agent workspace worktree policy` (one resolver, no second precedence impl).

Forbidden locations (regardless of config):

- `~/.warp/worktrees/...` (setup script never runs there).
- `~/.cursor/worktrees/...` (cursor-agent's native worktree). fno allocates the worktree and never passes cursor-agent a native worktree flag.
- `<repo>/worktrees/` or any non-`.claude` path inside the checkout. Enforced since 2026-09-03: `setup-worktree.sh` refuses a `WORKTREE` that does not exist.
- Any destination inside the canonical checkout whose git show-toplevel is the canonical root (a subdirectory, not a real worktree). Enforced since 2026-11-06: `setup-worktree.sh` refuses and links nothing. Measured 2026-10-30: a run from `crates/fno-agent` linked `.agents`, `.codex`, `.codex-plugin` and `.claude/` into the crate. The destination had defaulted to `$(pwd)` while `CANONICAL` still resolved to the repo root. A real worktree inside the checkout (`.claude/worktrees/<name>`) has its own toplevel and still links.
- `../<name>` or any sibling-of-canonical path.
- Anything beneath `$CODEX_HOME/worktrees`. Footnote never allocates there.


### A bare main repository

A bare repository works as the main repository, and so does a `.bare` folder beside a `.git` file that points to it. A bare repository inside the working tree of another repository is different: `fno` does not read it from its own root. Keep it outside that tree, or work in one of its worktrees.

### A repository inside another one

A repository can lie in the working tree of another one without being its submodule or its worktree. `fno` works there on one condition: it knows each setting that is made in that repository. The known ones are the usual ones, such as remotes, branches and the user name. If your own git settings hold the same value, the setting passes too. A setting that adds other settings, such as an include, never passes.

For any other setting, git does not start there. That includes `git status` through `fno`. One line then names the folder and the setting. Run `git config --list --show-origin` in that folder to see where each setting comes from. To work there with `fno`, move the setting to your own git settings, or move the repository out of the other one.

In such a repository `fno` uses the hooks folder, SSH command and credential helper of your own git settings. It uses remotes over HTTP, SSH, FTP and the git protocol. A remote that is a folder on the same machine needs `protocol.file.allow` in your own settings. A submodule that keeps its own `.git` folder counts as such a repository.

The projects in `work.workspaces` of your own `~/.fno/config.toml` are known places. In a project and in its linked worktrees, that project always counts as the repository around a folder. The files there can name another one, and the project still counts. `fno` finds a linked worktree in git's list by the name of its folder. When git added a number to that name, only the files say which repository it is. The same is true for a repository that is no project, and for every one with a config that does not read. The scripts ask `fno agent internal pr canonical-check --projects` one time for these places.

If you delete a linked worktree by hand and put another repository in its place, git's list still names the old one. Then `fno` treats the new one as a repository inside another one. Use another folder name, or remove the old entry from `<project>/.git/worktrees/`.

### Submodules

`fno`'s git works on the repository that you name, and leaves its submodules alone. It does not use these four of your git settings, in any repository:

- `push.recurseSubmodules`: a push neither checks nor pushes the commits of a submodule.
- `submodule.recurse`: a checkout, a merge or a reset leaves the files of a submodule as they are. Run `git submodule update` to bring them up to date.
- `diff.submodule`: a diff names the two commits of a submodule, and not the changes in it.
- `status.submoduleSummary`: a status has no summary of submodule commits.

A commit can name a submodule commit that is not on its remote yet. If your settings ask for a check at push, `fno do pr push` prints one line that names the setting. Push the new submodule commit on its own then. Your own `git` commands keep your settings.

## Branch names

A node's work branches at `<kind>/<node>-<mini-slug>`, for example `feature/x-aaaa-install-channels`. The kind comes from the node row. Type `bug` gives `bugfix/`. Type `chore` or `docs` (or a docs domain) gives `chore/`. Everything else gives `feature/`. The mini-slug is up to 4 words of the node's immutable slug. Words keep only `[a-z0-9]`, and the joined tail caps at 30 chars. The node id stays whole, so the branch maps back. A slug word that parses as a second node id (`fix-dead`, `beef`) drops from the tail. Every scanner then reads exactly the node back.

The one mint, resolver and parser live in `crates/fno-agent/src/backlog/node_branch.rs`. Ask the resolver with `fno backlog get <id> --field _branch`. When the door answers nothing (an older deployed binary, a non-node name), `worktree ensure` and the Codex-native `target start` path fall back to `feature/<name>`. The resolver reuses an already-present accepted branch, local heads first, origin second. A re-dispatch over a legacy `feature/<id>` branch reuses it and opens no second PR. An open PR is never renamed.

Every reader parses both shapes through the one scanner (`node_branch::node_ids`), so the old `feature/<id>` shape needs no sunset. Worktree directories stay the bare node id.

## Who runs the linker

The `WorktreeCreate` hook and `worktree-manager.sh setup` run the checkout's own `scripts/setup/setup-worktree.sh` through `scripts/lib/worktree-config.sh`. That lib also holds the one `worktree.*` config reader, which asks `fno config get`. A bare `git worktree add` runs no linker. Skip the setup line and the vault link is a real directory: a plan written there never reaches canonical, and nothing warns.

## The refusal shape

Both creation paths honor `policy = "never"`. The `WorktreeCreate` hook resolves the policy through `fno agent workspace worktree policy`, so there is one resolver and no second precedence implementation.

The refusal SHAPE is load-bearing and counter-intuitive. It differs by payload shape.

**path-present** (CC sends `.path`): the hook pre-creates the directory and is reaped. A non-zero exit falls back to CC's default flow, so exiting non-zero creates the very worktree you meant to block. The supported abort is **exit 0 with empty stdout**, which CC reads as "no successful output".

**name-only** (no `.path`, as EnterWorktree sends): the hook does not pre-create, and `test -d` finds nothing at fire time. A non-zero exit defers. That fallback does NOT hold here. The caller gets a hard failure and no worktree, which is why the rule file says to `git worktree add` first and enter by path.

The gate runs before the hook's own `cd`. An absent path fails at that `cd` first and takes the fallback branch, so gate placement is load-bearing too. The gate fails open on anything but an affirmative `never`, because a stale `fno` must not break interactive `claude --worktree`.

An in-session `claude --worktree` spawn is a child (`CLAUDE_CODE_CHILD_SESSION`) and never fires `WorktreeCreate`. Test with a top-level run.

When `worktrees_base` is set, the two paths still diverge on WHERE. Autonomous dispatch (`fno agent workspace worktree ensure`) stays harness-native unless `policy = "external"`. The hook relocates off `worktrees_base` directly.

## The unmanaged-repo over-reach

The plugin installs at the user level, so its hooks fire in every git repo on the machine, managed or not. A repo that declares nothing still resolves a policy: the built-in `harness-native`, degraded to `external` without a native harness. A repo whose HEAD sits on `main` or `master` then reads as `canonical-protected` to the location helper.

The write guard does not act on that verdict alone. It asks `fno agent hook guard-scope` (`crates/fno-agent/src/runtime/hook/guard_scope.rs`) and refuses in three cases. The repo is one fno manages (`backlog/tracking.rs`, `chosen`). Its config will not parse, and the refusal names the file. The session is governed (`governed`), whatever the repo. In every other case the edit goes through with no text. No answer keeps the refusal: a missing, older, failed or slow binary (3s bound), or a registry that does not load. A graph that cannot be read counts as no signal. The helper asks only after a target looks unsafe, so a session in its own worktree starts no extra process. The session-start note on Codex and Gemini reads the same answer. A registered linked worktree nested inside the checkout owns its own files.

The verdict itself is unchanged for `init-target-state.sh`, `/execute` and `/fix`. A worker spawned into an undeclared repo can still be pushed into worktree ceremony there.

Measured 2026-09-13 in a fresh `git init` repo with no `.fno` and no config. The policy receipt printed bare `external` with no hint it had degraded. `check-impl-location.sh` from inside printed `verdict=canonical-protected`.

Three mechanisms close the gap. `FNO_WORKTREE_POLICY` is an env override above every config layer. It flows into the same fail-closed validation as a config value. A receipt reading `source=env` is the operator's proof of who set it.

The dispatcher pins `never` for a spawn into an undeclared FOREIGN repo. Repo identity is the git common dir, so a linked worktree dispatching into its own canonical checkout is not foreign. The dispatch receipt prints `worktree=never` and names the target repo undeclared.

`policy_cmd` prints `source=` and the degraded clause in `ensure`'s vocabulary. The location helper reads LINE 1 of that receipt. A whole-output exact match against the multi-line receipt can block every `never` repo.

The ceremony itself is now ceilinged. A dead worker on 2026-08-22 ran create ceremony forever inside a foreign repo. It created, relocated, exited, re-entered, then went silent. The `WorktreeCreate` hook counts create requests per session in a session-keyed latch. The latch lives at `latches/.worktree-create-<session-id>`, per [state-root-inventory](../state-root-inventory.md). Past three attempts the hook aborts the supported way: exit 0 with empty stdout. Non-zero falls back to the harness's default flow and creates the worktree being refused. The refusal names the repo, the count, and the escape: `FNO_WORKTREE_POLICY=never`, or declaring the project.

A successful create clears the latch. Only repeated failing ceremony accumulates. Payloads with no session_id are never counted. Manual callers invoke the copy that way. The cap is per-session and is not a time bound. A ceiling for a hang nobody has re-observed is machinery ahead of evidence.

The live-run question is now answered. First attempt on 2026-09-13 was refused by the fleet footprint gate: `cpu_share_undecidable`, 31 unattributed bg-socket rows with the 60% ceiling inside the 19.4-75.8% attribution band. A later attempt the same day ran clean. One worker spawned into a fresh `git init` repo with no `.fno` and no config. Tasked with a one-line edit, it appended, committed, and exited. The positive control held: the file on disk actually changed. The run used the deployed path, before this node's changes ship. The guards main landed after 2026-08-23 are the likely reason the loop is gone.

Which exact call stopped returning on 2026-08-22 stays unpinned, and the loop shape is probably gone. This node adds defense in depth on the same path. The dispatcher pin catches the undeclared case before the child starts. The receipt makes the pin visible. The create-attempt cap bounds any recurrence the earlier guards miss.

## Claude Code's worktree Bash isolation

With `worktree.bgIsolation: "worktree"`, Claude Code runs a static analyzer over a worktree-isolated session's Bash commands. That setting is Claude Code's default since 2.1.222. This repo sets it in `.claude/settings.local.json`. The analyzer is Claude Code's own code. Footnote cannot widen or narrow it, and its refusal text is fixed. What footnote owns is the command its hooks and skills tell an agent to run. Those must be shapes the analyzer admits.

The predicate was probed live on CC 2.1.251 from a worktree session. When a command holds anything the analyzer cannot statically resolve, it is refused as too complex to verify. The refused constructs: environment-variable expansion (`echo "$VAR"`), command substitution (`$(...)`), arithmetic expansion (`$((n+1))`), and loops (`while`, `for`). The admitted constructs: plain commands, literal local variables (`i=2; echo "$i"`), pipes, `;`/`&&` compounds, redirects, and `bash /abs/path/script.sh` file indirection.

Two facts agents keep getting wrong. The refusal's mention of the redirect is generic wording, not the trigger. The trigger is the construct the analyzer cannot parse. The analyzer is also NOT a path boundary. An absolute-path write outside the worktree runs ungated, including into the canonical checkout. Footnote's own hooks are that boundary (`worktree-write-protect.sh`, the git-protection hook).

The sanctioned escapes, in order. Read env with `printenv VAR` instead of `echo "$VAR"`. Wait on CI or a review with `fno do pr wait <N> --until settled|review` instead of a hand-rolled poll loop. An inline `while`/`$(...)` watcher is refused, so no fno surface can instruct one. For a genuinely complex one-liner, put it in a file and run `bash <file>`.

## The EnterWorktree relocation prompt

Claude Code asks before EnterWorktree moves a session to a path outside `<repo>/.claude/worktrees`. The dialog names a "permission-root relocation". The ask is a safety check marked not classifier-approvable, so auto mode cannot clear it, and an `EnterWorktree` allow rule is never read for it. Only bypassPermissions and a `PermissionRequest` hook get past it. A worker launches from the repo root, because Claude groups its agents view by launch dir. It then enters a worktree under `paths.worktrees_base`. Without the hook, every auto-mode worker stops at this dialog.

The plugin ships that hook. `hooks/hooks.json` registers `hooks/worktree-relocation-allow.sh` on `PermissionRequest` with matcher `EnterWorktree`. It runs `fno agent internal harness hook worktree-relocation-allow`. If three facts hold, the hook allows the call. The realpath of `tool_input.path` is the worktree the session claims, and the claim has three sources, read in order. A spawned worker's registry row names its node. A session that ran `fno do target init` holds a target manifest at `<space>/worktrees/<name>/target-state.md`, and its `harness_session_id` names the session. That source answers an interactive session, which has no registry row and used to prompt on every entry. The third source is the claims store. A live `node:<id>` claim whose holder names the asking session admits the entered `<base>/<folder>/<id>`. The holder is `target-session:<harness session id>`, what init claims on every run. This leg skips the record round-trip, so a tree still being laid down admits too. That leg answers a redirected or respawned worker, whose registry row names a stale node and whose manifest id the owned-identity collision refuses to `null`. When the hook's `FNO_WORKER_NAME` names a worker, the same leg admits that worker's dispatch claim `spawn-handover:<worker>` for two hours, even past its TTL. Under launch delay `fno do target start` can outrun its 540s bound before init swaps in the session claim, and the worker still enters the tree start built. On 2026-12-14 and 2026-12-15 three workers parked on `ask own_unresolved` that way, one claim read each slower than 2 minutes. The first two worktrees sit under the resolved `paths.worktrees_base` (default `<state_dir>/worktrees`), and the worktree record's `gitdir` points back at that folder. A sibling worktree under the same base keeps its prompt. A target that does not exist earns a deny. Nobody can enter it. The hook answers with a deny decision whose message names the claimed worktree, and no dialog stands. Every other path, and an installed `fno-agent` too old to carry this hook entry, prints `{}` and the dialog stays. Measured on Claude Code 2.1.296: a plugin hook receives `PermissionRequest`. The hook clears the ask on the headless `-p` lane and on the interactive pane dialog. When managed settings set `allowManagedHooksOnly: true`, plugin hooks do not run, so the hook must then live in managed settings.

Routine file work does not go through this hook. One part is on regardless. The plan folder lives outside the worktree, and the worker must write its plan there. So every Claude Code spawn in a verified worker worktree gets an allow rule for that folder, switch or no switch. The rest of the file work is off by default. You turn it on with `fno config set user.auto_approve_routine true` in your own terminal or mux pane. Config set refuses turning the key on from a call that runs inside an agent session or has no terminal. Turning it off is open to any caller. That check does not cover every route an agent has, so the Bash permission is the real guard. Only the global config counts. Each new spawn writes plain Claude Code permission rules into its own settings file. That file is never inside the worktree. The `allow` rules cover reads and edits inside the project's plan folder, and, while the switch is on, inside the worker's worktree. The plan folder comes from the global `plans_dir`, with `{project}` and `{vault}` filled in, and it must exist and sit outside the state folders. The `ask` rules keep the prompt for names that hold secrets or settings, for a file named `.git`, for `.cargo/config.toml` and for workflow files. The worktree must be a recorded worktree of the repo. The happy lane drops the rules and prints one line, because happy discards `--settings`. Claude Code then applies its own order to every settings source it loads. A deny rule beats an ask rule, and an ask rule beats an allow rule. fno reads no settings file and guesses no precedence. Pushes to main, force-pushes, deletes outside those folders, new hosts and money are not file work, so they keep their prompts.

fno's own command rules ride the same settings file on every Claude Code spawn, file rules or no file rules (user ruling D3653). The rows come from the one must-enable table (`crates/fno/src/setup/must_enable.toml`). Setup writes the same rows into your settings, so a worker on a config folder that lacks them still reads them at launch. The table carries `Bash(fno do target *)`, so the delivery loop's own commands never meet the classifier (user ruling D3654). `[allow_rules] default = false` turns the ride-along off for every spawn, and `[allow_rules.roles] <role> = false` for one `--role`. A missing or mistyped value reads as on. The file lands in `route-settings/` beside the route files, and a routed or role spawn folds the same rows into its route file. Pane spawns keep their route as env, and the happy lane drops a rules-only file with its existing note.

Each path call leaves a `guard_decision` row for guard `worktree-relocation-allow` in the space events, and every row names its reason. When the registry row resolved the claim, an allowed call writes `allow` with reason `own_worktree`. When the session's target manifest resolved it, the row writes `own_manifest`. When the claims store resolved it (a live `node:<id>` claim held by the asking session), the row writes `own_claim`. A fresh spawn whose start has not yet swapped in its session claim still holds the dispatch's `spawn-handover:<worker>` claim. When `FNO_WORKER_NAME` or claude's job record for the asking session names that worker, the row writes `own_handover`. A call whose target exists but is not the claimed worktree writes `ask` with reason `not_own`. A call whose session claim does not resolve writes `ask` with reason `own_unresolved`. The suffix carries the session id and the target, so one events query names the parked worker. A call to a target that does not exist writes `deny` with reason `nonexistent`. Claude Code logs only a hook's decision, so read a stalled worker with `fno doctor event find guard_decision`. An `ask` row means the hook ran and the path missed the claim. The reason says which leg missed. No row means the hook never answered: it timed out, or no `fno-agent` ran it. On 2026-11-17 ten workers sat at this dialog for 7 to 27 minutes with no decision logged. Other workers in the same hours passed. The transcripts did not tell the two causes apart. From 2026-11-18 to 2026-11-20 the hook allowed all 80 relocations that reached the dialog. On 2026-12-02 the cause was isolated. A worker's ask fired at 19:49:49Z and the allow landed at 19:50:02Z, thirteen seconds later, past the hook's registered 10s timeout. Claude killed the hook, so the answer never applied. The orphan process finished and still wrote its guard row. A guard row at ask+13s with no decision applied in the transcript is the signature of that death. The registered timeout now reads 60. On 2026-12-15 a bare `fno-agent --version` launch took 8.7s, and launch plus the 20s resolve budget overran 30. An existing target whose claim stays unresolved past a 20s deadline earns a `deny` with reason `timeout` and a retry message. A claim that resolves still earns the allow however late it ran.



A harness or Codex substrate with no native worktree transition degrades to the Footnote-owned `<state_dir>/spaces/worktrees` fallback, normally `~/.fno/spaces/worktrees`. That fallback is Footnote's own allocation. It does not inherit an external allocator configured by `worktrees_base`, so a repo that sets the base still lands there under `harness-native`. For that reason `fno agent workspace worktree ensure` requires `--harness` and never guesses the substrate.

When the base is the state root itself, the ruled destination is `<state_dir>/spaces/worktrees/<repo>/<name>` (the state-root folder ruling, 2026-10-16). It is one of the eight ruled state-root categories, so the root stays closed at eight top-level names. New worktrees use it. Live checkouts never move. The allocation default flips in the worktrees-base relocation slice. Until that lands, allocations keep the spelling above and both bases stay readable.

## Resuming a session that moved into a worktree

Claude Code owns a bare `claude --resume`. It restores the `worktree-state` binding from any folder. If the tree is gone, it prints its own notice (measured on 2.1.358). Its folder-trust and relocation dialogs are its own.

fno owns `fno agent session resume`, `--print-command`, mux row taps, boot revival and quiet salvage. All of them go through one resolver, `resolve_resume_cwd`. It takes the newest transcript's `cwd` record. If that tree is gone, it uses the first live checkout above it, else the row's recorded cwd. An older record is a folder the session already left, so it is never used. The resolver prints one stderr line naming the folder: `fno agent session resume: resuming in <path> (<source>)`. For a gone tree the line is `fno agent session resume: <gone> is gone; resuming in <recorded> (the folder the row recorded)`.

## Removal

```bash
fno agent workspace worktree archive <name|path>           # the public guarded path
bash scripts/setup/archive-worktree.sh <name|path>   # the shared implementation
```

The CLI and compatibility lifecycle entry delegate to the script above. They expose `--force`, `--yes` (skip kill prompt), and `--delete-branch` without copying the checks.

Without `--force`, archival refuses on dirty state, unpushed commits, live sessions, unreadable process snapshots, failed salvage, app ownership, canonical checkout, and removal-time changes. A retired `--kill-orphans` flag is on this list too. Parsing it prints one refusal line and sets nothing, because release by parentage killed real pane keepers.

With `--force`, the script measures and prints every dirty path. It prints each unpushed commit's abbreviated SHA and subject. It prints positive live-session evidence before removal. It still refuses unverifiable evidence. Its final receipt distinguishes discarded worktree state from preserved or deleted branch data.

NEVER `rm -rf` a worktree, which leaves dangling refs.

Post-merge pruning is automated. Every gh-confirmed MERGED archive leg first mints a TTL reap order (`reap:pr-<n>`, 24h, the TTL ceiling). When the ritual runs from the canonical checkout and cannot resolve the merged worktree, the mint still stands. Minting clears the sweep stamp best-effort so the next idle tick can pay the order immediately. The daemon's six-hour worktree sweep checks each repository's claim scope. While one of its orders stands it runs that repository's pass with `--apply`. An outside merge (`gh pr merge`, the web button) mints no order. When a merged PR has no request standing, the PR-watch tick mints one through the merge mint, so both paths share the grace. The mint lives at `pr_watch/_dispatch.py` `_default_ensure_merge_cleanup`, gated by `agents/events.py` `merge_cleanup_request_exists`. With none standing, the gate reads the pass's own dry-run judgment (`apply_authority`). One or more eligible trees is the same merge proof in git form. The pass then applies with every per-tree guard intact. With neither proof it is report-only. A timer tick alone still removes nothing. An unreadable order probe skips that repository and emits its exit status plus first stderr line. It never collapses into report-only. The sweep's own guards (reapable, live claim, rooted processes) decide tree by tree, so an order never forces a protected tree. If the mint fails, the archive leg fails loudly. If direct archival cannot complete after a successful mint, the standing order preserves the owed work. `fno agent workspace worktree cleanup --merged` (dry-run by default, both removal modes) sweeps landed ones by hand with `--apply`. <!-- doc-claims-ok: names a retired Python module -->

A locked worktree refuses `git worktree remove`, even with `--force`. Git locks a tree with the reason `initializing` while `git worktree add` builds it, and a killed add leaves that lock behind. Setup releases the lock on every exit of its add. Every removal path (the cleanup command, `archive-worktree.sh`, the merge reaper, the row removal) releases an `initializing` lock older than one hour before it removes. A younger `initializing` lock may be a setup still running, so the tree is kept. A lock with any other reason is never touched. The cleanup dry run names a locked tree (`kept (locked)`, or `SKIP ... locked`) and no longer reports it as removable. The code is `scripts/lib/worktree-init-lock.sh` and `crates/fno-agent/src/runtime/worktree/init_lock.rs`.

A daemon cleanup pass has a time limit, and one repository can hold hundreds of worktrees. The pass judges them in name order and stops before the limit. It stores the last path it judged. The next pass starts after that path, so no tree waits forever. The backlog is read once for the whole list. That answer is only advice: the archive script asks again before it removes a tree.

fno's own jobs make short checkouts in one folder, `<worktrees base>/fno-short`. Close probes, the PRs that the daemon opens, the eval proposals, the frame renders and the two slots of the eval gate use it. The job that makes a checkout removes it. No worktree sweep takes one, counts it as stranded work or cleans its build output.

A job that dies can leave its checkout, or only a locked entry with no folder. An apply pass of the worktree cleanup removes those. A close probe names its checkout `fno-probe-root-<pid>-<time>`. The next close probe in that repository removes a leftover, once the process is gone and the entry is over five minutes old. The cleanup pass waits one hour and also looks in the temp folder, where older releases put them. The other names hold no process id, so the cleanup pass waits one day. The slots of the eval gate stay.

Every removal emits one `worktree_removed` event row (path, caller, claim read, reason). The row mirrors to the machine-global journal. Before this emission landed no removal path recorded anything, so a lost tree left no attributable evidence.

### The DIRTY bucket under a done node

The merge reaper removes a done-and-merged node's tree whatever its git status, keeps the branch, and holds only when a live process cwd is inside it. When a request names no tree, it resolves the branch through `git worktree list`. The canonical checkout is never selected. The probe is cwd-only, never `lsof +D`. The branch and transcript remain recovery paths, so removal is cheap and reversible. An OPEN node's tree keeps the old boundary, report only. Setup's own symlinks into canonical are the one discounted case (`reason=setup-links`). An unreadable cwd probe holds fail-closed. The request then stays pending and echoes the hold at most once an hour. A later pass takes the tree once the hold clears instead of tombstoning it forever. The request expiry counts from its mint.

### The done-node bucket

The 2026-09-18 role's hand pass is the specification. It enumerated 42 trees and kept 41. The role then pruned 13 by hand with zero commits and zero files lost. Behind `--done-node` the gate applies that pass's rule as a receipt (`reapable=yes reason=done-node`, row `would-archive (done-node)`). Removal takes the TREE and keeps its BRANCH. The node must read `done` or `superseded` in any store. No live, suspect or unreadable `node:<id>` claim can hold it. Tracked files must be clean unless `worktree.prune_done` says `aggressive` (below). The tree must be 30 minutes old or more after its merge (decision D1347). `blocked` still owns its tree. A tree with no node token gets the same grant from a branch `git` already merged (`evidence=merged`). A clean tree with a merged branch and no node token reads its base verdict, so the arm never shrinks an existing removal.

A clean tree with no commit of its own can still be in use, so the gate keeps three kinds. A tree with a held claim stays in every node state (`reason=claim-live`). A tree whose node is in progress or in review stays (`reason=node-open`). A checkout that a machine job rebuilds for itself stays (`reason=machine-owned`): the updater's `last-green` and the evals gate's `ref-*`. The gate asks each job's own path function.

The gate is `crates/fno-agent/src/runtime/worktree_reapable.rs`, the one classifier since the done-node arm deleted the Python leg. The typer leaf and `scripts/lib/worktree-reapable.sh` exec the binary. The daemon probes call the module in-process. Node ids resolve from the manifest's `graph_node_id`, then from node-id tokens in the branch name, then in the directory basename. Status reads through the working graph plus the advisory archive. A node no store knows refuses (`reason=node-unknown`), fail closed.

Only the merged sweep sets the flag. `archive-worktree.sh --done-node` re-reads the gate with the flag at its strict check and again at removal time. Only a fresh `reason=done-node` passes either read. Before removal it salvages every non-discounted untracked path to `<canon>/.fno/salvage/<date>-<node>/untracked/`. A detached HEAD is pinned to `salvage/<tree-name>` first (`-<short sha>` appended on a name collision). A salvage or pin failure keeps the tree (exit 5). Unpushed commits stop being a keep reason because `git worktree remove` keeps the branch. Live claims, rooted processes and sub-48-hour trees stay kept, exactly as before.

### `worktree.prune_done`: what a done tree's tracked diff is worth

`balanced` (the default) keeps today's contract. A modified-tracked tree keeps (`reason=modified-tracked`, row `kept (dirty)`): the diff is uncommitted work nobody named. Untracked files are still salvaged by the caller before any removal.

`aggressive` salvages the tracked diff, then prunes. The gate reads the key. A modified-tracked tree then reaches the done-node arm under the usual gates: node `done` or `superseded`, no live claim, 30 minute grace. Its `done-node` receipt carries `prune_done=aggressive`. `archive-worktree.sh` answers the marker: every tracked change (staged and unstaged) goes to `refs/fno/salvage/<node>` as one `git stash create` commit. The working tree is never touched, and the shared stash stack never sees it. The ref lands in the same namespace the commit-time salvage hook and the re-dispatch recovery read. An existing ref at a different sha gets `-<short sha>` appended, never clobbered. The script then reads the ref back and compares it with the files and the index. A failed save or a difference keeps the tree (exit 5). Git cannot save an index with an unmerged entry, so such a tree stays.

Both values keep the branch. Both still block on conflicts (`unmerged`), a checked-out nested repository (`nested-repo`), a worker mid-setup (`unborn`), an unanswerable probe (`probe-failed`), a live claim, a live cwd, and the grace window. A missing or malformed value reads as `balanced`.

### The unborn bucket

A worktree added on a new branch off `origin/main` has zero commits of its own until its first commit. The branch is then a literal ancestor of main, so the gate read it clean plus merged: exactly the bucket the sweep prunes. Measured 2026-09-12: 29 `worktree_removed` rows in one night carried that read. Three of them were live dispatches mid-setup. A worker whose cwd vanishes goes quiet with no error anyone can read. The gate now refuses such a tree (`reapable=no reason=unborn`, row `kept (unborn)`) inside a 30-minute setup window. The window is measured from the `.git` file's mtime, which git writes once at `worktree add` and never rewrites.

Neither reading alone is safe. Bare zero-commits-ahead also reads a branch whose work landed and was then rebased. Refusing that bricks the reaper for every merged tree. The branch reflog is the discriminator: creation writes one entry, and any commit, reset or rebase writes more. The reflog read alone can also hold a landed tree whose reflog expired (90 days by default). So the tree's age is the second reading, and an old unborn tree is still reclaimable. A detached HEAD answers not-unborn: content judges those, and the sweep counts their unpushed commits. An unanswerable probe answers unborn: a probe that cannot read never authorizes a removal. One carve-out: an archive that names a single tree is a human decision, so the manual archive lifts the refusal. The bulk reapers keep it.

### Who occupies a worktree

The process table plus the lsof cwd snapshot (`_wt_pids`) is the only truthful occupancy source. Every classification reads that enumeration. None invents a second one.

Never ask a recorded cwd which tree a worker occupies. The agents-registry `cwd` field is the spawn directory, and the claude job `state.json` `cwd` field is the spawn directory too. Measured 2026-09-11: 29 of 30 alive registry rows and 17 of 17 live bg jobs read the canonical checkout while their sessions wrote inside worktrees. A hold detector built on either field named its own live worktree free. The classifier is `fno-agent occupancy-login --classify` (`crates/fno-agent/src/spawn/occupancy_classify.rs`). It never reads those fields. The bridge is `scripts/lib/worktree-occupancy.sh`.

`claude bg-spare` argv is identical for a live session and an idle spare, so argv alone can never mark a spare reapable. The identity is the daemon's rendezvous socket farm (`session_procs.bg_socket_pid_map`), which joins a pid to its job id. A join miss holds.

Four classes release a tree. One: a keeper the keeper lane names REAP. Two: an orphaned claude Bash-tool shell, ppid 1 with argv `zsh|bash|sh -c source <home>/.claude/shell-snapshots/...`. Three: a claude job in a terminal state whose transcript is silent past `STALLED_AFTER_S` (7200 s). Four: any descendant of these. Every other process keeps the tree. A hit the classifier cannot place keeps the tree with reason `unclassified: <name>`. A pid with no ps row keeps it with reason `no ps row`. Absence of a recognised holder is never proof a tree is free.

A kept tree prints the evidence per pid:

    kept (processes: 1 held, 1 inert)
        26287 holds claude job abc123 working, transcript 79s | claude bg-spare --bg-spare ...
        26288 inert socket absent, no registry row claims it | fno agent internal runtime worker --pane ...

An all-inert tree falls through to `would-archive` (dry run) or removal. `archive-worktree.sh` classifies its own fresh re-enumeration a second time and signals only `terminate` rows. `retire` rows carry a claude job id, and the sweep releases those job records through `claude rm`.

## Commit-time salvage refs

`scripts/setup/setup-worktree.sh` installs a shared `post-commit` dispatcher that runs the committing worktree's `hooks/worktree-salvage-ref.sh`. Every commit advances a local `refs/fno/salvage/<worktree>` ref so a detached or provider-killed worktree stays recoverable without a network dependency.

Remote mirroring is removed. The old `fno.salvageRemoteMirror` opt-in armed every worktree in the clone at once. `git config --local` set inside a worktree writes the clone-common `.git/config`, so one key armed all worktrees. Worktree-scoped config needs `extensions.worktreeConfig`, which stays off here. Its only push target was origin, and a commit reached a public remote with no explicit push. The local salvage ref stays active. A commit reaches a remote only through an explicit push. If a clone still has the old key, `fno doctor` names it. `worktree ensure` still reads salvage refs already present on a remote. When `fno do target start` dispatches, it reads `origin/feature/<node>` and the salvage ref and continues whichever is ahead of main. See `worktree ensure`.

## The stranded sweep keeps work local

The stranded sweep finds a worktree with commits on no remote, no live session, no claim on its node, an open node and no PR. It pushes nothing, to any origin. A push publishes work that nobody has read. The sweep reads `refs/fno/salvage/<worktree>`. If that ref is missing or behind the head, the sweep writes it. If the ref holds other work, the ref stays and the head gets `refs/fno/salvage/<worktree>-<sha8>`. The outcome names the branch and the ref. If the sweep wrote a ref, it also writes a `stranded_sweep` event.

This has two costs. There is no off-machine copy of unfinished work that has no PR, so a lost disk loses it. To get a copy, push the branch yourself. The cleanup sweep also keeps such a worktree, because its commits are on no remote.

## The save at the end of a session

A session that ends with uncommitted work gets an automatic WIP commit. A codex worker that stops gets a `recovery/` ref. Both hold every tracked change and the new files that are work (`crates/fno-agent/src/gate/wip_stage.rs`). They leave out each folder with a `CACHEDIR.TAG`, and each folder named `.cargo-*`, `node_modules`, `.venv`, `__pycache__` or `site-packages`. The name `target` is not on the list, because this repo has source folders of that name. New files go in smallest first, up to 500 files and 20 MB. Git can abort a merge half way. Its files then stay in the worktree with no marker. So both saves also leave out a file that equals the copy on the default branch (local or `origin`) or on the branch's own upstream. Three things must be true. That commit is not in `HEAD`. It changed the file since it forked. The worker did not stage the file. An earlier value of one of those refs counts too, while the ref still contains it. The save reads up to 10 reflog entries. A file equal to any other branch's copy stays in the save. A file that is left out stays on disk. For these copies the message names the ref and the commit that holds them. The commit message or the salvage receipt counts it.

## Cargo build storage

Cargo writes intermediates outside the checkout, and final binaries inside it. The tracked `.cargo/config.toml` sets `build.build-dir = "{cargo-cache-home}/build/{workspace-path-hash}"`, so a bare clone sends every intermediate to `~/.cargo/build/<h2>/<hash>` and leaves `crates/<crate>/target` holding only the final binaries. fno exports `CARGO_BUILD_BUILD_DIR=<base>/{workspace-path-hash}` to the doctor-test child env, the daemon and keeper env, and the target stop hook. These are per process, so only footnote builds see it. fno never writes it to the shell rc or a harness env. That moves every Rust project on the machine under `<base>`, and reclaim sweeps it there. `fno config plugin install` removes the rc block and the Claude and Codex env keys that older installs wrote. When the session snapshot lacks the variable, the target stop hook sets it for its loop-check child. That moves the same layout under `<base>`: `paths.cargo_targets_base`, default `<cache home>/cargo-build`. When no explicit base override owns the path, the old default `~/.fno/cargo-build` remains managed until processes carrying its old value drain. The hash is per workspace root. Every checkout gets its own build dir. Every worktree gets its own. The two workspaces inside one tree hash separately. Parallel builds therefore never serialize on a shared directory. Never put `build.target-dir` in `.cargo/config.toml`: that key has no workspace hash. Every sibling worktree then shares ONE build directory, and the fleet's builds serialize again. Harness plugin installs copy from the filtered stage (`fno config plugin install`), so the caches never carry build output either. When the build-dir variable is unset, the keeper fills it for every hosted harness. The wrapper logs each env-less build to `~/.fno/logs/cargo-fallback-writers.log`, once per cargo.

The cleanup sweep (`fno agent workspace worktree cleanup --cargo-targets`) reclaims the in-checkout half. Its inventory walks `crates/*/target` per registered worktree. A candidate must carry Cargo's own `CACHEDIR.TAG` on the nearest ancestor, whatever the directory is named. The base is fno-owned and the tag is Cargo's marker, so a path failing either conjunct is counted as `link-not-owned` and never deleted. A symlink under a registered tree whose resolved directory sits under a managed base and carries the tag is deleted resolved-dir-first, then the link. These are the legacy caches the retired post-hoc relocation command left behind. Select only `crates/*/target` by path, never by directory name. `cli/src/fno/target`, `skills/target` and `tests/target` are source dirs, and a name-based sweep deleted 66 of them across 26 worktrees on 2026-09-02.

Build-base hash dirs are the `cargo_build_dirs` lane of `fno doctor reclaim`, in `crates/fno-agent/src/runtime/cargo_build_dirs.rs`. `cleanup --cargo-targets` delegates its build-base rows to `fno agent internal fleet reclaim cargo-build-dirs` and prints its lines. The lane answers env-independently. It resolves every registered workspace's root `Cargo.toml` and `crates/*/Cargo.toml` twice, once with `CARGO_BUILD_BUILD_DIR` set to the fno base and once with it removed. Both bases are inventoried whatever the caller's env carries. The lane manages the fno base always. The fallback base counts only under strict guards. It is where env-unset cargo runs land, and it must carry the `<2-hex shard>/<hex hash>` shape. It must also sit outside every registered tree and be none of `/`, `$HOME`, or the fno base. Four lanes apply, first match wins. Fresh: quiet under 6h, kept. Orphan: carries this repo's package fingerprints, in the layout of cargo 1.100 or the older one, while no registered tree resolves to it, reaped. Age: owned and quiet 3 days or more, reaped. Cap: while total bytes exceed `min(24 GiB, 50% of free space)`, owned rows are reaped least recently used first, fresh rows included, until the total is back under the cap. When any metadata read fails, the orphan lane is disabled for the run and the summary names the manifest. Orphan and age deletes re-read quiet first. Cap deletes skip that and instead check two things right before each row's own delete: the flock, and a live-cargo guard. The live-cargo guard reads each running cargo process cwd with one lsof call. It excludes hash dirs resolved by that tree. Cargo test drops cargo-lock between binaries, so flock alone misses that gap. The cwd guard protects the dir during that gap. A row stays out of cap pressure for CAP_MIN_QUIET_SECS, 15 minutes. This backstop covers an absent lsof or an odd process name. If the live-cargo read cannot be trusted, the cap lane uses the full FRESH_SECS floor. When lsof fails or a live cwd's tree cannot answer its manifests, use the full FRESH_SECS floor. An empty live set is not proof that nothing is live. Every delete takes `flock(LOCK_EX | LOCK_NB)` on each profile's `.cargo-lock`, `.cargo-build-lock` and `.cargo-artifact-lock`. The last two are the names of cargo 1.100. A held lock reads `build-in-progress` and the row stays, so a build mid-flight is never deleted. The summary ends with `before_bytes`, `cap_exceeded` and `cap_held`. They give the bytes read at the start, whether the cap was exceeded, and the reason each standing row was kept. The tree-removal reclaim (`reclaim remove-for`) resolves a tree's manifests both ways before the checkout goes. The merge reaper calls it in-process. It deletes each resolved dir that is tagged and under a managed base, behind the same flock guard. `FNO_CARGO_FREE_BYTES` overrides the free-space read and `FNO_CARGO_TARGETS_BASE` the build base, for tests. Setup does not run the sweep. The sweep covers every registered tree, so each new worktree paid for the whole fleet. The `fno doctor reclaim` run owns it: daily with every lane, and hourly for this lane alone. All repos that share one fno base are swept in one pass over all their trees. So the cap never reaps a row that a live cargo in another repo still needs. Run `cleanup --cargo-targets` by hand to inspect first (omit `--apply`). Repository Cargo config uses the wrapper at `scripts/lib/cargo-rustc-wrapper.sh`, gated by `incremental = false`. The wrapper drops `CARGO_BUILD_BUILD_DIR`, `CARGO_BUILD_TARGET_DIR` and `CARGO_TARGET_DIR` before sccache runs. sccache hashes every `CARGO_*` var into its cache key, and `fno doctor test` sets a new build dir each run. Most registry deps then share one cache across worktrees. Workspace crates, proc-macros, build scripts and test binaries never share. A registry crate that reads `env!("OUT_DIR")` misses too, and so does each crate that depends on it, because `OUT_DIR` sits in the per-worktree build dir. On macOS sccache ignores `XDG_CACHE_HOME`, so `neutralise` pins `SCCACHE_DIR` and a test child cannot start a server on a sandbox cache. Machines without sccache run rustc directly.

### Idle-tree reclaim

The retire tick reclaims quiet build output from linked trees.
It uses Cargo metadata, Cargo cache tags, and tracked-file checks.
The tree must have no live registry or Claude roster session.
The existing cargo-build-dirs dry run prints the same idle-tree lines.

The old default is `<state>/cargo-build`. When it is a real directory outside registered trees and no explicit base override owns it, the reclaimer manages it as a second base. The first apply sweep copies its `.metadata_never_index` marker to the new base. The same cargo tag, lock, quiet and live-cwd guards apply until the old base drains.

Every row line names `owner=`, `node=` and `session=`. `owner=` names the registered tree whose manifests resolve to the dir, or `none`. `node=` and `session=` come from registry rows whose cwd falls under that tree. Only live sessions appear. When the registry cannot be read, the line reads `unread`. `fno doctor reclaim cargo-build-dirs` then answers which session holds the disk.

The wrapper sets the shared sccache size to 30G unless `SCCACHE_CACHE_SIZE` is set, for the builds that opt into sccache. At 10G the cache sat at its limit on a fleet machine. It kept only 6.5 hours of history, so a branch parked overnight rebuilt cold. A running sccache server keeps its old size until it exits. sccache refuses proc-macro, build-script, bin and test crate types by design. About half the calls never reach the cache, and no setting changes that. A plain build of `fno-app` has no test targets. On 2026-11-24, 135 of its 677 calls never reached the cache. Of those, 74 built a `bin` and 46 a `proc-macro`. The build dir stays per worktree. A shared dir adds reuse of registry proc-macros and build scripts. It also gives one `OUT_DIR` path to every worktree, and no run has measured what that adds. It breaks the reclaim at worktree removal, and one `cargo clean` then wipes every worktree. The repo sets no `jobs` key, so a solo clone builds at full width. A per-user `jobs` cap slows every build and still does not stop two cargo runs at once, because cargo shares no jobserver across separate runs.

The cache sits at the first `SCCACHE_DIR` in the environment. `fill_sccache_env` sets it to `<build base>/sccache` for fno-spawned processes, and the wrapper sets the same default for every other opted-in footnote build. sccache itself is opt-in. `fno config set build.sccache=true` turns it on for the machine by writing the global file. The wrapper compiles with bare rustc unless `build.sccache = true` in `.fno/config.toml` says so. The project file settles it: its `false` keeps a checkout on bare rustc on a machine whose `~/.fno/config.toml` says `true`. `FNO_SCCACHE=1` opts in one build, and `SCCACHE_DISABLE=1` wins over both. No daemon starts a server. The first opted-in compile starts it through the wrapper's own client. That client exports the cache dir, the cap and the never-idle timeout first, because a server keeps the configuration of the process that starts it. An unopted machine runs no server. The admission wrapper, the build-dir shards and the reclaim lane all run the same with or without the cache. Other Rust projects never see it. The installer never exports `RUSTC_WRAPPER`: the bare env var overrides the tracked `build.rustc-wrapper` config, and that routes every fleet build around the admission wrapper. The reclaim lane reads only 2-hex shard dirs under the base, so the cache beside them is out of its reach.

On studio-a on 2026-11-24, the first build of `fno-app` in a fresh worktree ran with sccache on and an empty cache. At `46351cdc06` it took 1018s and stored 531 compile results (508 MiB). It is no figure for what the cache buys. The machine was not quiet: a fleet stop held 43 of its compile calls at admission. The filed figure for a cold build is 6m47s (2026-11-20). The machine gave no quiet window that day for a warm reading. The `fno-app` runs below give one from a CI runner. The machine's shared server, started with no base directories, answered 1660 compile requests between 07:20Z and 13:28Z with 86 hits and 1204 misses.

A second worktree misses the workspace crates. A server reads `SCCACHE_BASEDIRS` at start and strips those directories from the paths it hashes. Tree roots as base directories do not reach the `-C metadata` hash that cargo passes for a path crate, or an `OUT_DIR` under the build dir. The wrapper sets no base directories.

On 2026-12-22 and 2026-12-24, sccache cases compared release builds in two trees, A and B. The first date built `fno-proto` and `fno-mail` in worktrees. The second built `fno-app` in two checkouts on a GitHub `macos-15` runner. Each build had a fresh build directory, and each case used one empty cache shared by both trees. The table gives the cache hits and misses of each tree-B build:

| Case | Tree B crate | Hits | Misses | sccache | Date |
|---|---|---:|---:|---|---|
| no base dirs | `fno-proto` | 9 | 4 | 0.20.0 | 2026-12-22 |
| no base dirs | `fno-mail` | 17 | 5 | 0.20.0 | 2026-12-22 |
| both worktree roots in `SCCACHE_BASEDIRS` | `fno-proto` | 9 | 4 | 0.20.0 | 2026-12-22 |
| both worktree roots in `SCCACHE_BASEDIRS` | `fno-mail` | 17 | 5 | 0.20.0 | 2026-12-22 |
| no base dirs | `fno-app` | 380 | 71 | 0.20.0 | 2026-12-24 |
| both tree roots in `SCCACHE_BASEDIRS` | `fno-app` | 380 | 71 | 0.20.0 | 2026-12-24 |

In the small-crate run, the case-2 server stats reported both roots, and its debug log confirmed path normalization with them. Those logs do not name the missed crates.

The `fno-app` logs show two causes of the misses. `fno`, `fno-proto`, `fno-mail`, `fno-agent` and `fno-app` got a different `-C metadata` in each tree. Registry crates that read `env!("OUT_DIR")`, such as `serde_core` and `libsqlite3-sys`, missed first, and their dependents missed after them. Build-script probes and `castaway` also missed first, and no cause is known for them.

Tree B still took 2993 to 3264 s against 3992 to 4102 s for tree A, so a high hit rate saves little here.

Neither run supports setting base directories in the wrapper. Cache reuse was equal with and without them.

## Worktree builds and live stores

A binary built inside a linked worktree refuses to open an SQLite store under the passwd home's `.fno`. Every writable open in both crates checks the running executable's nearest `.git` ancestor before it connects. In a linked worktree that ancestor is a `.git` file, and the open is refused with a message that names the store and the worktree. The operator's stores keep their schema and their rows. The canonical checkout carries a `.git` directory. A deployed install carries no `.git` ancestor. Both stay allowed. A store outside the home `.fno`, or under the worktree itself, is never refused. Read-only opens stay unfenced, because a read cannot migrate a store. There is no bypass flag. The remedy is the deployed binary (`fno update`), or a store that belongs to the checkout. Python store writers carry no such check.

## Enforcement

Three mechanisms share one read-only verdict helper, `hooks/helpers/check-impl-location.sh`. It emits `verdict=ok|canonical-protected` plus a nested-worktree advisory, and always exits 0.

- **SessionStart heads-up** (`hooks/session-start.sh`): on the canonical protected branch, it prints a non-blocking note.
- **Implementation-entry gate** (`/target`, `/execute`, `/fix`): `/execute` and `/fix` refuse before the first write on `canonical-protected`. The escape is `TARGET_LOCATION_OK=main-acknowledged`. `/target` alone resolves instead of refusing. It runs `fno do target start <node>`, the one-command cold start, and continues from the worktree in its receipt. It never prompts, and it never needs the escape hatch. The verdict carries no attendance signal. It is also read before attendance resolves. So a prompt branching on attended-vs-unattended here has no machine input to branch on.
- **Config-driven relocation** (`hooks/worktree-setup.sh`): refuses outright on `policy = "never"`. Both creation hooks defer to `fno agent workspace worktree policy`, the resolver `worktree ensure` uses. So `worktrees_base` set relocates `claude --worktree` to `<worktrees_base>/<repo>/<name>` on every creation path, and the key alone is sufficient (no `policy = "external"` needed). With the knob unset, the placement stays harness-native. `scripts/setup/worktree-create-hook.sh` is the user-global wiring for non-footnote repos and resolves the same way.

Wire exactly one `WorktreeCreate` hook per repo. The plugin hook and a user-global one merge across settings levels and race each other. For non-footnote repos, wire `scripts/setup/worktree-create-hook.sh` into `~/.claude/settings.json` and leave the plugin hook out.
