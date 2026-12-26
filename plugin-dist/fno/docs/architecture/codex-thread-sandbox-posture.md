# Codex thread lane: sandbox posture and the git grant

What sandbox posture a codex worker resolves to on each launch lane. What that worker can write. Why the git common dir rides every `turn/start` on the thread lane. Settled 2026-09-06 after 36 of 65 codex threads that day died creating their feature branch with `Unable to create .git/refs/heads/<branch>.lock: Operation not permitted`.

Read this with [codex-thread-driver.md](codex-thread-driver.md), which records the transport and the 2026-08-28 live probe that showed `turn/start` honors `sandboxPolicy.writableRoots` while `thread/start` ignores a policy object.

## Two lanes, two meanings for yolo

fno launches a codex worker two ways, and the same `yolo` boolean means a different thing on each.

| | headless (`codex exec`) | thread (app-server) |
|---|---|---|
| carrier | argv | JSON-RPC frames |
| yolo emits | `--dangerously-bypass-approvals-and-sandbox` | `"sandbox": "danger-full-access"` scalar on `thread/start` |
| yolo effect | the sandbox is really gone; grants are moot and correctly withheld | the scalar reaches the server, but the worker still runs under the server's `workspaceWrite` default |
| git grant | `codex_git_writable_args` on the bounded posture, one shared resolver | `granted_roots` on every posture, same resolver |

The trap is the asymmetry in the middle row. On the headless lane, withholding the git grant under yolo is correct: a bypassed process has no sandbox to grant against. On the thread lane, withholding the policy does not remove a sandbox. A `turn/start` without `sandboxPolicy` means "keep whatever the server already had", and what the server already had was `workspaceWrite` with the project `.git` read-only. The worker was sandboxed with every grant suppressed, the one combination that cannot write `.git` at all. That is also why the failure was always EPERM and never EEXIST: lock contention reports `File exists`, a permission denial does not.

The machine-level `sandbox_mode = "danger-full-access"` in `~/.codex/config.toml` does not save a thread either. `thread/start` takes an explicit scalar, and the measured behavior keeps the server default for the sandbox object the lane never sends.

## The grant

Every thread now carries `granted_roots` on every `turn/start`. The roots are the caller's state dirs plus the repo's git write roots. Those are the common dir and, in a linked worktree, its own gitdir. codex keeps that gitdir read-only inside the common dir. The exec lane grants with the same `provider::git_write_roots` resolver. The roots are additive to the workspace. When the server reports a resolved posture, the policy echoes it, so nothing else about the posture changes. Both resolvers are fail-open: an unresolvable root is skipped, never a failed spawn.

The grant rides every turn rather than only the first, because a turn-level policy becomes the thread default and a resumed thread re-resolves its posture. Sending it per turn makes resume carry it for free.

## The bounded profile

A bounded codex worker can no longer change repository settings. fno gives it a codex permission profile in place of the older sandbox setting. The worker still adds, commits, rebases, fetches, pushes and tags. `spawn/codex_profile.rs` builds the profile, and every bounded lane uses it: thread start and resume, exec, exec resume, pane, and the spawn probe.

- **Turns.** A turn on a thread with the profile sends no `sandboxPolicy`. codex uses such a policy in place of the profile. The registry row records `turn_policy_source: profile`. A thread that has another setting now gets no turn from fno until it has its profile back. In a pane, a person answers. A thread without a pane is opened again, see the next point. The grant described above applies to threads without the profile.
- **A thread that was quiet.** A daemon start loads the bounded threads with a turn in the last 30 minutes. It leaves older ones closed. If mail finds that such a thread lost its profile, the daemon opens it. The thread then has the limits that its row records, and a later change of them is gone. This happens once per mail, and it starts no turn. Then the mail goes out again. If the limits cannot be read, the thread stays closed. If codex does not take them, it stays closed too. The mail stays queued, and the receipt says `thread-not-reopened`. `fno mail ask` opens an orphaned thread in the same way.
- **A worker that was stopped.** After `fno agent session stop`, mail starts no turn in a codex thread. It stays queued, and the receipt says `worker-stopped`. The automatic notices of the daemon leave the worker alone too. They also wait while a loops pause holds a worker. `fno mail ask` opens the worker again, and so does `fno agent session resume`. A worker that the terminal sweep stopped still takes mail.
- **Resume.** codex saves the name of the profile with the thread, not its contents. fno sends a definition again on each resume, and names it in the same config. codex builds the config of a loaded thread again when its config file changes. A definition without the name fails there. A resume without them fails with an error. The resumed profile holds what the folder is granted today, as far as the thread's row already had it. An older and wider grant is cut to that. Folders that a person added to the spawn stay. When a bounded thread comes back with full access, its turns carry the bounded setting that the row recorded.
- **Panes.** A pane that resumes a thread on the shared server cannot carry the profile. fno loads the thread there first, then starts the pane. A small process watches the thread for one more minute, so that codex can attach. The server loads a thread that nobody watches again, from the settings of the pane. Those have no profile, and codex exits.
- **A restart of the codex server.** An open pane of a bounded worker then stops. Its codex client cannot load the thread again, and no key or slash command in the pane changes that. The daemon arm `codex_restart_watch` sees the new server start. It works on one pane at a time. `fno agent session resume` runs in a new tab. Once codex shows its composer there, that pane takes the seat of the stopped one. The tab, the split and the focus stay. Text that a person left in the composer goes along and is not sent. The audit row of that step keeps its size and digest, not the text. A pasted block or an image cannot be read, so the text says what was lost. The screen does not show a line break at the right edge of the pane, so that one comes back as a space. When the resume fails, the stopped pane stays as it was. fno tries three times for each server start. fno waits while a person types in the pane or has a menu open there. It does not touch a pane that shows another conversation.
- **Mail for a stopped pane.** Before a send types, it asks the server whether the thread is loaded. It also compares the start times of the client and the server. Mail for a stopped pane goes to the thread, and the receipt says `pane-screen-stopped`. When the two start times do not settle it, the mail goes to the thread too. A pane that still works shows the message. When the server gives no answer, nothing is typed. The mail stays queued, and the receipt says `codex-server-gave-no-answer`. For a pane whose thread has the profile no longer, the mail stays queued too. The receipt says `thread-has-no-current-profile`. A new pane without a message has no turn that fno can read. fno then asks the server. codex answers only for a saved thread, so fno first gives the thread the name of its worker. A send with `--force` still types.
- **An older codex server.** A pane worker attaches to the shared codex server. When that server is older than the profile, the pane keeps the older setting, and the spawn prints a line. A thread does not start there.
- **Other worktrees.** The folders where fno places worktrees for workers are read-only, except the worker's own worktree. The list comes from `worktree::policy::every_base`, beside the resolver that places them. A pane worker gets its node's worktree before it starts, as a thread worker does.
- **Your codex config.** Under a profile codex ignores the table `[sandbox_workspace_write]`. fno asks codex what that table allows, with one short command in the older sandbox. The question repeats the config settings and the `--profile` typed on the spawn. The profile then opens `/tmp` and `$TMPDIR` only where codex says they are open. A headless or pane worker gets its network the same way, and a thread always has it.
- **A repo that codex does not trust yet.** The start of a thread makes codex trust its repo. From then on codex reads the repo's own config. For a thread fno asks both ways and keeps the stricter answer.
- **No answer.** A headless or pane worker starts without temp folders and without network, and the spawn prints a line. A thread does not start or load. fno asks twice before that. Mail for such a thread stays queued, and the receipt says `codex-gave-no-sandbox-answer`.
- **A folder that is gone.** A bounded thread without its worktree does not load. fno does not resume it either. Its profile has nothing to build on. Mail for it stays queued, and the receipt says `thread-folder-missing`. Once the folder is back, the thread loads again. Another client can load a thread first, without its profile. That message stays queued with `thread-loaded-without-profile`. All of this holds for a thread without a registry row too. When codex does not know a session id, or no codex server runs, the send is refused as unknown.
- **A saved thread.** It keeps what its last turn had, from the rollout. A temp folder that the config closes later is closed on the next load.
- **The name.** Each launch gives its profile a new random name after `fno-bounded-`. codex merges the tables of its config files. A config file with a fixed name in it can thus add to that profile. A saved thread takes the new name on a resume.
- **Your codex config files.** A worker cannot change the codex config that applies to it. That is each `.codex` folder from the top of its worktree down to its folder, and your own `config.toml`. The files that these link to are read-only too.
- **Folders in your codex config.** The profile does not take `writable_roots` from the config. Name the folder with `--add-dir`. A pane takes no typed folder.
- **fno's own container.** A headless worker that runs in the container of `[sandbox] provider` gets no profile. The container is the boundary there, and codex's own sandbox is off in it.
- **Subfolders.** A worker can start below the top of its worktree. When a grant reaches that worktree, it writes the whole worktree. In any other worktree folder it writes only that subfolder.
- **Git settings.** The worker's shell gets `branch.autoSetupMerge=false` and `rerere.enabled=false`. Without them git writes where the profile refuses. It then stops half way through a checkout or a merge.
- **The probe.** Before a code spawn on a thread or pane, the probe tries two writes. The profile must refuse both. If one lands, no worker starts.
- **Where it applies.** macOS, codex 0.179.0 or later, and a folder in a git repo. Anywhere else the older setting stays, and the spawn and `fno doctor` print a line that says so. Outside a git repo, that line names the folder. A thread that already ran keeps its setting until the server loads it again.

A bounded worker cannot run `git gc`, `git worktree add` or `git fetch --unshallow`. `git push -u` pushes and does not save the upstream. `git branch -m` renames the branch and prints an error about the config. `git checkout --track` and `git sparse-checkout set` fail. A `GIT_CONFIG_COUNT` list from your own environment does not reach the worker. An `--add-dir` on a thread takes a full path. In a repo with submodules it cannot commit inside a submodule. In a repo that stores refs as reftable it cannot commit at all. The spawn prints a line for these two.

The profile protects the settings of the worker's own repository and the worktrees that fno places for other workers. What a worker leaves in its own workspace is code that nobody reviewed yet. The profile uses no wildcard rule. codex takes a wildcard only to deny, and such a rule blocks folder renames. npm and cargo then fail.

## Commits and pushes with nobody present

fno sometimes commits or pushes for a worker that stopped, or repairs a pull request in the background. Your git hooks do not run on those commits and pushes. A pre-push check of your own does not run on them either. CI still checks the pushed commit. Hooks run as before on each commit and push that you or a worker starts, and that includes a worker that a background run dispatches.

fno never pushes the unfinished work of a worker that stopped. The work stays on its branch and under a local `refs/fno/salvage/` ref.

## Network access

Bounded thread turns carry `networkAccess: true`. The keeper socket and `gh` egress share one seatbelt switch. With network left off, a directory grant cannot claim a node. Every graph-keeper call dies on `graph store unavailable (unreachable): [Errno 1] Operation not permitted` before the worker changes anything. Operator ruling 2026-09-10: grant network on the turn policy and keep `workspaceWrite`.

The switch was located with `codex sandbox` on 2026-09-13, driven from outside the lane. With `sandbox_workspace_write.network_access = false`, a Python AF_UNIX connect to `~/.fno/graph.json.store.sock` returned errno 1. `gh api user` did not connect. With `network_access = true`, the connect succeeded. `gh api user --jq .login` printed the login from the keychain token. Controls held both ways. Outside the sandbox the connect succeeded. With network off, a write outside the workspace was denied, and curl did not resolve a host.

The live-server arms prove the turn carrier. They ran on 2026-09-14 on codex-cli 0.154.0. The setup: one private `codex app-server --listen stdio://`. One thread started with the `workspace-write` scalar and `approvalPolicy: never`. Then two `turn/start` frames, each carrying a full `sandboxPolicy` with `writableRoots: []`. Outcomes are read from `item/completed` command outputs, never from model prose. A nonce file per arm is the control:

- `networkAccess: false`: the AF_UNIX connect returned errno 1 and the nonce file was written. `gh api user --jq .login` printed `bllshttng` with exit 0.
- `networkAccess: true`: the connect returned 0. `gh api user --jq .login` printed `bllshttng`. The nonce file was written.

The false arm carries one unexplained reading. It contradicts the 2026-09-13 seatbelt run: the same network-off posture that refused the unix socket let `gh api user` reach the GitHub API. A loopback-proxy path is plausible and unverified. Do not build on either side of that contradiction. The unix-socket refusal is the measured fact this lane rides.

The scalar posture reading moved with the server version. On 2026-08-28 a `thread/start` with the `workspace-write` scalar resolved `networkAccess: false`. On 2026-09-14 the same scalar resolved `networkAccess: true` on codex-cli 0.154.0. This machine sets `[sandbox_workspace_write] network_access = true` in `~/.codex/config.toml`. The per-turn frame is what the lane controls. The false arm shows it overrides the resolved posture in the restricting direction too.

The exec and resume lanes and the pane TUI still take network from `~/.codex/config.toml`. They read the config file or build their own policy. fno sends them no sandbox object.

## How this was found, so nobody re-buys the wrong turns

The EPERM correlation hunt refuted five explanations with evidence. An untrusted project path: every blocked thread used the trusted canonical repo as cwd. The VS Code surface: present on blocked and working threads alike. The spawn originator: same. Spawn burst concurrency: rates too close to carry a conclusion. The app-server binary: one daemon served both the clean window and the failing one. A same-second correlation between blocked threads and a ChatGPT desktop plugin process stayed unexplained. It is a confound this mechanism does not need.

One proposal was refuted on lane evidence: dropping the headless `if !ctx.yolo` grant guard. That guard governs `codex exec` argv only, where yolo emits the bypass flag and no exec run is ever yolo-sandboxed. Its test states a true invariant and stays. The lane discriminator is sharp. 44 of 49 blocked rollouts carry the `fno-mail-inject` clientInfo of the app-server handshake. Zero carry `codex_exec`. Both `codex exec` rollouts in the same scan worked.

## Posture fidelity (was: Known limits)

Both posture-fidelity gaps the section above named are closed.

The spawn client no longer spells its posture as a `yolo` boolean on the thread lane. `resolve_thread_posture` resolves the typed pair - sandbox half plus approval half - and both halves ride `thread/start`, `thread/resume`, and every `turn/start`. A `permission_mode` of `read-only:on-request` launches read-only with approvals on request, and the exact string is stamped on the row as `requested_permission_mode` (schema v35) so a resume replays the request, not a derived name. Fail-closed refusals name the codex vocabulary: an unknown sandbox half, an unknown approval half, or both keys at once refuse the spawn instead of degrading to bounded.

The per-turn policy never fabricates a posture. It echoes the server's RESOLVED posture with only the roots widened (`workspaceWrite`), or - when the server names no sandbox - builds from the recorded request, stamped `turn_policy_source: requested` on the row. Requested, resolved, and current-turn policy are therefore three distinguishable readings on every row. Nothing narrows a deliberately bounded run, and nothing invents a bounded posture for a full-access thread: a resolved `dangerFullAccess` posture is echoed unchanged, and an unresolved full-access request builds a `dangerFullAccess` policy rather than a `workspaceWrite` one. A resolved `readOnly` posture is echoed without any widening.

The yolo scalar caveat stands as a SERVER fact, not an fno gap: a thread started with the `danger-full-access` scalar may still run `workspaceWrite` server-side. fno names what it asked for (`sandbox_posture`), what the server resolved (`resolved_sandbox`), and what each turn carries (`granted_writable_roots` + `turn_policy_source`), so the gap is measurable instead of silent.

A thread can also be narrowed after launch by a settings change fno did not send. A measured 2026-09-21 `thread_settings_applied` moved a live yolo thread to the `:workspace` profile, and no fno event fired at that second. The held driver already echoes the posture recorded at `thread/start` on every turn it drives. The mail and resume-wake lane now reads the row's recorded posture too. A row recording full access gets a `{"type":"dangerFullAccess"}` turn policy, and the live-posture probe is skipped. The next `fno mail send` or resume wake therefore restores the thread. A turn another client starts is the remaining gap: it runs under whatever the server last resolved until fno's next delivered turn.

The pre-launch sandbox probe judges the worker's OWN requested posture (never a hardcoded `workspace-write`), and proves access with a harmless canary write inside the granted roots beside the `gh` and git ref-lock checks. Its negative control closes the detector gap: a write OUTSIDE the granted roots must fail, and when that control succeeds the verdict is `unknown`, never `reachable` - a detector that cannot fail has proved nothing. Exit 85 and the `sandbox-probe:` marker are unchanged.

## The default scope (an operator decision, recorded open)

Footnote reads no `~/.codex/config.toml` and writes none. The one key that sets a codex worker's default posture is `config.agents.defaults.harness.codex.permission_mode` (and its per-command overlays), and it is UNSET by default: a worker launched with nothing named keeps the lane's bounded default, `workspace-write:never`. The key sits in the existing harness-overlay precedence line documented in [role-based-model-routing.md](role-based-model-routing.md).

No default widens any existing posture. fno's builtin word `bypassPermissions` translates on every codex lane. The pane lane carries the bypass flag. The thread lane resolves the same word to the same full-access pair through `resolve_thread_posture`, with the spelling recorded. Genuinely foreign words still refuse by name rather than degrading to an unnamed posture. The machine-wide alternative - `sandbox_mode = "danger-full-access"` in `~/.codex/config.toml` - stays an open operator decision this project does not make for them.

The one exception is the role. A titled codex spawn is a lead, and a lead must write the state root (`~/.fno`) to spawn, claim and journal. When the spawn names no posture at all, the role widens the lane default to full access at the one resolver (`resolve_thread_posture` for threads, `codex_pane_default_tokens` for panes - rung `builtin.role`); every level 0..=2 is a lead rank. A posture the operator spells always outranks the role default: `--permission-mode workspace-write:never` on a promoted spawn lands bounded, because explicit intent is never widened behind the operator's back. `-Y`/`--yolo` rides through unchanged. Workers keep the bounded default.

## Native subagent inheritance

A Codex native subagent inherits the parent thread's current effective posture: there is no separate child knob upstream, so the parent's per-turn policy is what a child runs under. fno records the parent's effective policy on the row (`turn_policy_source` plus the resolved posture); when that reading is `unknown`, a child's inherited posture reads `unknown` too and is never reported as permitted. The roster names the parent thread id beside the inherited posture rather than deriving a second answer.
