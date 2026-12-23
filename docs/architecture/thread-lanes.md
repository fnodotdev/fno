# Thread lanes

A thread is fno's own persistent session lane: fno can put a worker on a live session by id, end the client, and re-attach later. Whether a harness can take that lane is not a property of the harness. It is a property of what fno has built for it. This page is the rule the code follows, the measured lane table, and the gate that keeps the table honest.

## Is this page for you?

You ask why a spawn landed on a pane instead of a thread, or whether a harness can host a background lane at all. This page owns the threadability selector and the lane table. Misreading it pins a substrate flag a harness refuses, and the spawn dies at classification.

Not for: what restore does with a dead lane, or which session ids are resumable. That is [workspace-restore.md](workspace-restore.md) and [pane-worker-relaunch.md](pane-worker-relaunch.md).

## The selector

Threadability is derived, never named. The selector is one field in the packaged capability contract, `crates/fno-agent/src/harness_capabilities.toml`: `resume_strategy.forms`. The resolver reads it with three branches and contains no harness name, so a new row lands in its lane with no code edit.

- `interactive_attach` declares a form: the lane is `attach`.
- Otherwise `interactive_resume` declares a form: the lane is `keeper`.
- Otherwise: `none`, and no lane can be built.

The resolver is `HarnessContract::thread_lane` in `crates/fno-agent/src/spawn/harness_capabilities.rs`. The Python resolver retired with `cli/`, so one contract has one reader.

## The two lanes

`attach` is the harness owning the session store. Its `interactive_attach` form declares the argv a client uses to re-enter a live session that survives out of process. fno renders that argv, joins the session, and the harness keeps it alive.

The `attach` lane has two destinations. The lane alone cannot pick between them. Both claude and codex answer `attach`, because both declare an `interactive_attach` form. Their sessions are owned by different processes. The discriminator is `pre_exec` on that same form, and it needs no new field. `pre_exec` names the process that keeps a session alive with no client attached.

| Harness | `interactive_attach` | Who owns the live session |
|---|---|---|
| codex | `pre_exec = ["codex","app-server","daemon","start"]`, then `codex resume {session_id} --remote unix://` | a shared harness-owned server, started outside the spawn |
| claude | no `pre_exec`, `claude attach {short_id}` | the claude harness supervisor (`claude daemon run`, one per `CLAUDE_CONFIG_DIR`), which hosts each session in its own `bg-pty-host` |

A self-registered Codex row is resumable through the app-server only when its matching rollout metadata names `source: vscode`. That signal distinguishes a Codex Desktop thread from a one-shot `exec` row; a missing or mismatched rollout source does not make the row attachable.

A `claude --bg` session is fully interactive. It has a pane (`fno mux pane read`, `fno mux pane send`). It takes replies into its message queue. Attach with `claude attach {short_id}` or `fno agent session attach`. Only the `headless` substrate is one-shot.

Codex resumes request `excludeTurns: true`. The reply carries thread metadata and resume state, while conversation history stays on the server. Returning full history can exceed the WebSocket client's 16 MiB frame cap. This applies to startup recovery, control actions, and delivery probes. If `turn/start` explicitly rejects an unloaded thread, delivery resumes that exact thread and retries once. Resume refusals preserve the server reason. A missing turn acknowledgment never permits replay.

A non-empty `pre_exec` means the daemon ensures the harness's own server and delegates to it. An empty `pre_exec` means the harness starts its own supervisor on demand, so fno ensures nothing. The spawning client exits once the session is backgrounded. The daemon does not host that session. A thread spawn for such a harness is refused there, with a pointer at the client-side lane. `handle_spawn` in `crates/fno-agent/src/runtime/daemon.rs` routes on `thread_lane` and then `attach_needs_server`, never on a harness name.

That refusing arm is the reason the split is written down. A route that tested the lane alone sends a claude thread spawn into codex's app-server, because both read `attach`. No claude thread spawn reaches the daemon today. The arm guards the next attach-lane harness rather than fixing a live misroute.

`keeper` is fno owning the PTY. The harness declares `interactive_attach` as `unsupported` while `interactive_resume` declares a working argv: the transcript persists, but no live process does. A thread on such a harness needs fno to hold the terminal for the session's whole life. For pi that lane is hosted and driven. A pane-less keeper process (`fno agent internal runtime worker --keeper`, `crates/fno-agent/src/runtime/pane_keeper.rs`) holds the pty master. Mail reaches the thread through the keeper's Input frames: the payload as a bracketed paste, then the submit CR as its own write. Stop and rm deliver the Kill frame down the row's own socket. The seven-step restart journey passed end to end on pi 0.84.2. With the mux server and the daemon lane both SIGKILLed, the keeper-hosted child kept its pid, cwd and session id. The daemon-start sweep re-bound the same registry row on restart, and the session store gained no file. A second prompt through mail was answered from the first turn's memory.

One invariant governs the daemon's role, because the epic prose once said otherwise: the daemon does not HOST keepers, it DISCOVERS and REBINDS them. The keeper is a separate process whose parent is launchd, never the daemon; `handle_spawn` in `crates/fno-agent/src/runtime/daemon.rs` still states that the daemon hosts no agent PTYs, and the daemon-start sweep only walks existing keeper sockets and re-binds survivors to their registry rows.

A `keeper` harness with no built lane still gets an honest refusal naming what is missing, never a verdict that the harness cannot thread.

## Promotion

`fno agent spawn --promote <scope> --as thread` applies the same authority and occupancy checks as pane promotion. Every built persistent carrier can carry the role. One-shot and headless requests refuse promotion because they exit after one answer. Rust owns the seed, validation, registry effects, journal facts, and receipts. Python uses the existing write boundaries. Codex carries promotion fields into the app-server request so the row is promoted at mint. Keeper carriers settle promotion before submitting the lead seed. When a carrier's session identity is not a full UUID, the manifest writer reports an unarmed loop. The receipt distinguishes that state from a recorded role.

## What a thread survives

Measured 2026-09-21, on the question of who owns a claude thread. The owner is the claude harness supervisor (`claude daemon run`, one per `CLAUDE_CONFIG_DIR`). It hosts each session in its own `bg-pty-host`. The fno daemon hosts none. The spawning `fno agent spawn` client parents nothing and exits once the session is backgrounded.

| Event | The thread | Evidence |
|---|---|---|
| Its spawner exits | survives | an isolated probe: a `claude daemon run --origin transient` whose spawner was killed kept running at ppid 1 (2026-09-21) |
| A supervisor restart | survives | all 10 logged restarts from 2026-09-15 to 2026-09-19 read `dead=0` and adopted every worker |
| Host power loss | dies | the 2026-09-20 outage: every claude session on the host stopped within three minutes, the next supervisor start read `dead=19`; the 2026-09-21 outage read `dead=17` |

After a host restart the harness relaunches only some sessions. fno covers the rest. The daemon retire arm keeps a worker whose node reads `in_progress` and whose roster row lost its process under `dead open work`. The nudge ladder's Resume rung resumes it with the commit-your-work order. The decision: a node that lost its worker is always resumed, never left stranded.

## Where each harness sits

| Harness | Lane | `thread` row | Why |
|---|---|---|---|
| claude | `attach` | true | Attach form is a subcommand; the session store is the harness's own, and the unattended restart journey passed. |
| codex | `attach` | true | Attach goes through the app-server daemon, which keeps the session alive out of process; the journey passed. |
| agy | `keeper` | true | Resume is a session flag, `agy --conversation {id}`, and the id is callee-minted: `agy -p` prints a JSON envelope carrying `conversation_id`. Measured 2026-09-03 on agy 1.1.24. The minted id named a real db under `~/.gemini/antigravity-cli/conversations` and a fresh process restored that transcript. The Python journey retired with `cli/`. The HEADLESS lane stays unmeasured and the arm refuses it by name. |
| cursor-agent | `keeper` | true | `create-chat` mints the chat id before the child launches, so the id exists before any worker starts. `--print` is output-only, so there is no one-shot form to offer instead. |
| grok | `keeper` | true | `--session-id` adopts a caller-assigned uuid and `--resume` on a fresh process recalls a prior turn across a SIGKILL. Re-using a spent id is a grok refusal, never a resume, so the arm refuses a resume-form spawn rather than rendering a create form with a used id. |
| opencode | `keeper` | false | The serve lane is launch-only, and its session binding is `store-lookup` with `required = false`, which races the store write; the keeper PTY itself is built and reusable. fno mints the serve session and drives each turn over HTTP, and it answers the turn's permission asks (see [Permission asks on the opencode serve lane](#permission-asks-on-the-opencode-serve-lane)). |
| pi | `keeper` | true | The keeper PTY is built and the seven-step restart journey passed: both supervisors SIGKILLed, the recorded child pid surviving under the same keeper, cwd/session id/session store unchanged, the second mail prompt answered. The bit backs the thread lane a one-shot dispatch resolves onto; the autonomous `/target` template still refuses at the loop gate until pi's loop extension ships. The pi thread spawn arm is the Rust client's `keeper_spawn.rs` (row 5 of the agents port); the Python leg still serves python mode until the dispatch_spawn port deletes it. |
| zcode | none | false | The TUI is unbuildable on the measured 3.14.3 install: the bundle resolves no `@zcode/tui`, so a TUI launch exits 1 before painting. There is no persistent child to keep and no attach lane. The measured lane is headless one-shot turns with session-id read-back: `zcode -p` mints `sess_<uuid>`, `--resume` recalls it from a second process, and `fno agent mail ask` resumes by name. Measured 2026-09-29. |
| muse | host | false | `muse serve` speaks MSP on stdio, so an fno host (`fno agent internal runtime worker --muse-host`) holds the session and serves a socket, the footnote host's shape. The client's host arm runs before the keeper arm, so the resolver's `keeper` reading of `muse resume <id>` is never used for a spawn. A second host cannot take a session another host holds (`sessionInUse`), so there is no attach lane. Measured 2026-10-24 on Muse Code 1.4.12, echo provider. |
| gemini | n/a | false | Refused earlier, at `command_surface`: the harness is deprecated in favor of agy and never reaches the thread gate. Its resume form would otherwise read `keeper`. |

## Declared servers on the opencode serve lane

The opencode thread lane runs on one shared `opencode serve` per agents home. That serve reads its provider config once, when it boots. So fno boots it with every server declared under `model_routing.providers` that has an `openai` endpoint and at least one declared model. The document rides `OPENCODE_CONFIG_CONTENT` and holds only `{env:NAME}` for each key. The key values ride the serve's own env, one name per server, and never enter the document or the state file. The state file records the server names under `providers`. Every worker on the serve can read those key env vars, because opencode's tools inherit the serve's env.

A spawn on `<server>/<model>` reuses the running serve when it already carries `<server>`. A later config edit or key rotation alone never restarts it, so a rotated key reaches the serve at its next restart. When the serve lacks the server, fno reads `GET /session/status?directory=<d>` for each directory that holds an opencode worker. On a quiet serve it stops the serve and boots a fresh one. When any session is busy, or a read fails, the spawn refuses and names `fno agents restart`, so no worker loses its session. opencode 1.18.33 has no all-directory status read and ignores `PATCH /config` for a new provider. That is why the check runs per directory and the provider comes in at boot.

## Permission asks on the opencode serve lane

A thread worker has no person at its terminal, so somebody else must answer its permission asks. On the opencode 1.x serve lane that is fno. The user's own opencode rules decide first. fno writes no permission config into a 1.x serve. So an act the user allows never asks, and an act the user denies never runs. Before 2026-11-11 the serve booted with an `OPENCODE_CONFIG` file holding `{"permission":{"*":"allow"}}`. That `*` merged last and beat the user's own denies.

fno creates each worker session with `POST /session?directory=<cwd>`. The create body carries the worker rules. `question`, `plan_enter` and `plan_exit` are denied, because no person answers them. `external_directory` is allowed for the worktree and for every `FNO_WORKER_ADD_DIRS` root, which is the state-root grant.

Each turn runs under `fno agent internal runtime worker --opencode-turn <spec>` (`crates/fno-agent/src/runtime/opencode_turn.rs`). Prose rides `prompt_async`. A slash command rides `POST /session/{id}/command`. That route expands the template in the serve, and its answer comes at the end of the turn. The driver polls the pending asks once a second. It stops once the session goes idle.

Each ask goes through one ladder, `crates/fno-agent/src/runtime/thread_permission.rs`. fnod gets one choice question (`routine`, `unsure`, `irreversible`). A sure `routine` answer allows the call once. An unsure, untrained, slow or absent fnod refuses the call with a note, which the model reads as the tool's refusal. A sure irreversible act is filed as an outstanding ask and held. So is every act the user's own `ask` rule raised, whatever fnod answers: the user already said who decides. fnod down never allows. No corpus head is trained on the question yet, so today every ask outside a user rule goes to the model. The outstanding ask names the worker's node, because the intake refuses a question with options and no node. When it cannot be filed, the call is refused with a note. Each answer journals one `thread_permission_answered` event.

A held ask waits on the serve itself. A person answers it with the command its question prints: `fno agent ask <name> --answer allow_once|deny --approval <ask id>`. A grant with no ask id, or with one that is no longer pending, is refused and lists what is pending. A `deny` with no id goes to a held ask, else the oldest. The question shows the whole request as JSON strings on one line, with its metadata, such as the diff of an edit. If part of it cannot be shown, the ask takes only `deny`. An edit needs its `metadata.diff`. A `bash` or `shell` ask needs `metadata.command`, because its patterns leave out `cd` and variable assignments. Once the ask leaves the pending list, the hold lapses or the driver ends, the question closes. A killed driver leaves its question ids in `agents/turns/<session>.held`, and the next driver of the session takes them over. With no ask pending, the command exits 2. After `agents.thread_permission.hold_minutes` (default 30) the driver refuses the call with a note naming the question id. The serve never times an ask out on its own: an unanswered ask stayed pending for 742 seconds in the measurement.

The codex thread lane answers through the same ladder over its own protocol. See [Approvals on the thread lane](codex-thread-driver.md#approvals-on-the-thread-lane).

The V1 frames, measured on opencode 1.18.33 on 2026-11-11:

| Call | V1 (1.18.33) | V2 (2.x docs) |
|---|---|---|
| List pending | `GET /permission?directory=<cwd>` answers `[{id, sessionID, permission, patterns, metadata, always, tool}]`. With no `directory` it reads `[]` while an ask waits. | `GET /api/session/{sid}/permission` answers `{data: [{id, sessionID, action, resources}]}` |
| Reply | `POST /permission/{id}/reply?directory=<cwd>` with `{reply: once|reject, message?}` | `POST /api/session/{sid}/permission/{id}/reply` with `{decision: once|reject, message?}` |

1.18.33 also serves the `/api` routes, but its asks never show there. fno never replies `always`, because that saves a rule and fno owns no permission layer. A 2.x serve boots with no fno permission config, the same as 1.x. Its launch goes over `/api/session` with the worker rules in the 2.x `permissions` shape (`{action, resource, effect}`). The driver then answers its asks. On opencode 2.2.2 the idle signal is `GET /api/session/{sid}`: `time.busy` stamps a turn's start and `time.idle` its end. The user's rules come from `GET /api/config?directory=<cwd>`, a list of config documents, each with its own `permissions` list. 2.2.7 is unmeasured.

## The keeper arm table

Four harnesses reach the keeper lane. Each wanted the same forty lines of spawn code. Refuse the launch options this lane has no measured spelling for. Refuse `--once`, and sometimes `--resume`. Call the lane driver, paste the seed against this TUI's own idle paint, emit the event, return the receipt. Only the data differed. So `crates/fno-agent/src/spawn/keeper_spawn.rs` holds one loop, and the capability contract holds one `[harness.<name>.keeper]` row per harness.

A row names the axes it CARRIES. Every other axis is refused by name rather than dropped in silence, so one tuple answers both questions and the two answers cannot disagree. Refusal sentences stay per-harness and verbatim, because a refusal is runtime text a person reads.

| Field | What it records |
|---|---|
| `carries` | The launch axes this lane has a measured spelling for. The complement is the refusal set. Every entry must name a `_lane_b_thread_spawn` parameter: `model`, `yolo`, `permission_mode`, `add_dir`, `effort` or `resume_session_id`. An override naming anything else raises a TypeError at spawn. |
| `ready_marker` | This TUI's own composer-idle paint, the positive marker the seed waits for. |
| `once_refusal` / `resume_refusal` / `headless_refusal` | Why the lane is absent, in the sentence the operator sees. |
| `bypass_flag`, `bypass_always` | The never-prompt flag. `bypass_always` is for a TUI whose first approval has nobody to answer it. |
| `clear_modal` | `(regex, keys)` for a TUI that paints a blocking modal before its composer. A TUI behind an unanswered modal runs nothing while holding a live registry row. |

Two harnesses need a launch completion no field can express, so it lives in Python beside the loop (`keeper_thread._FINISH_ARGV`) rather than in the row. pi appends its provider/model pair, because bare `pi` defaults to provider google. agy upserts folder trust, because a folder agy does not trust puts a modal in front of the composer and in front of the mint.

The mint is per row too. `cursor-agent` and `agy` are callee-minted-read-back: the harness makes the id and fno reads it back before the TUI launches. `pi` and `grok` take fno's own UUIDv4. Either way the id exists before any worker starts. A caller-supplied id is validated, never minted: a truncated id is a different conversation to the harness, not a resume. The agy mint is a real model turn, so it carries the spawn's selected model, effort and permission posture instead of the harness defaults. The posture is the agy arm of the one permission vocabulary in `crates/fno-agent/src/spawn/codex_posture.rs`, applied by `crates/fno-agent/src/spawn/agy_launch.rs`. The lane default is the bypass, and an explicit `--permission-mode` replaces it. Every launch prints the posture it ran with.

## Row status

A row's status comes from what drives it, never from a pane that is not there. A pane row's verdict is scraped from its grid. A thread row's is written by its driver: the inside-leg hooks on claude, the daemon's own turn state on codex. Both land in the same `inside_leg` field, so the reader never knows or cares which driver wrote it. A driver fno cannot reach answers nothing. Its ttl'd report ages out and the row honestly reads `?`, the gap admitted rather than a death inferred.

## What a thread lane carries

A spawn never refuses a flag because of the substrate. The carrier facts live in the capability contract beside the lane tables. A `[harness.<name>.thread]` row covers the daemon/argv lanes (claude, codex, opencode). A keeper row answers through its `passthrough` field. `carries` names the launch axes the lane takes in its native form. `passthrough` names the fenced `--` token spellings it maps. `["*"]` means the lane appends every token to its argv. One predicate (`harness_map.thread_uncarried`) reads the row. The spawn front door demotes a spawn carrying an unmapped flag to the pane. The demotion is loud: never a refusal on the substrate, never a silent drop.

| Flag | codex thread (app-server) | claude thread (`claude --bg`) | keeper threads (agy, cursor-agent, grok, pi) | opencode thread (serve) | headless |
|---|---|---|---|---|---|
| `--effort` | `turn/start.effort` | argv | argv where `carries` names it | no token | argv |
| `--add-dir` | `state_dirs`, which becomes `turn/start.sandboxPolicy.writableRoots` | argv | argv where `carries` names it, else pane | pane | argv |
| `--permission-mode` | `thread/start.sandbox` through `resolve_thread_posture` | argv | argv where `carries` names it, else pane | pane | claude, grok |
| `--role` | pane (a route needs env the shared daemon cannot see) | carried | pane | pane | claude only |
| `--agent`, `--tools`, `--deny-tools` | pane, which refuses (codex has no spelling) | argv | pane | pane | claude only |
| `-- <tokens>` | `-c`/`--config key=value` to `thread/start.config`, `--add-dir dir` to `state_dirs`, any other token to pane | appended to the argv | appended to the keeper launch argv | pane | appended to the one-shot argv |

Some flags are not harness CLI flags at all: codex `--agent` has no spelling on any substrate. The pane refuses those on every substrate. The text names the `--` fence as the way to pass the harness's own flag. On codex, `-c` is `--cwd` on `fno agent spawn`. The codex config spelling rides the fence instead: `-- -c key=value`. The daemon parses it into `thread/start.config` with TOML-typed values. The raw tokens are stored on the registry row. A daemon restart re-parses them onto `thread/resume`, so the operator's per-thread config is not silently dropped.

Seat and honesty are different answers. `thread_seatable` measured True on 2026-09-11 for claude, codex, opencode, agy, cursor-agent, grok and pi. That is why the table gives opencode a `thread` row carrying `model` only. Every other opencode flag demotes to the pane until the serve lane maps it. Whether the opencode thread lane is HONEST is a separate open question with its own verdict. This row records only what the lane carries today.

## Converting a pane

A session that STARTED on a pane reaches the thread lane with one command: `fno agent session resume <name> --substrate thread`. It keeps its session id, its transcript, its node, its claims and its role. `--dry-run` prints the plan and changes nothing. `--allow-new-id` is the disclosed, authorized path for a harness that mints a new id anyway. A titled row refuses that flag. Moving a role to a new id is succession, not conversion.

Which mechanism a harness uses is declared, not derived. It lives in `[harness.<name>.conversion]` in `crates/fno-agent/src/harness_capabilities.toml`, and the classifier branches on the strategy alone. A derivation gets opencode wrong: `thread_lane` answers `attach` for it, so opencode goes down claude's path and forks the session the operator asked to keep.

| Harness | Strategy | Keeps the id | What actually happens |
|---|---|---|---|
| muse | `host-resume` | yes | The fno-owned `muse serve` host relaunches on the same session id after the revive probes the row's host socket and proves no listener holds it. A live listener refuses with already-live (the -32021 second-holder measurement), so a revival never opens a second holder. |
| agy, cursor-agent, grok, pi | `keeper-rebind` | yes | Nothing stops. The keeper socket is renamed from `mux/panes/` to `mux/threads/`, the mux server drops its subscriber seat, and the daemon's keeper sweep rebinds the row by socket path. Same pid, same session. |
| codex | `server-resume` | yes | The pane TUI owns its rollout in-process, so it must exit first, confirmed by ESRCH. The shared app-server then resumes the same rollout id. |
| claude | `client-resume` | yes | The pane stops, then the client relaunches the session detached. The resumed id is READ BACK from the roster and compared before it is accepted, never promised blind. |
| opencode | `unsupported` | n/a | The serve lane carries `model` only and the lane's honesty is the open question above. Refused rather than forked. |
| gemini | `unsupported` | n/a | Deprecated in favor of agy. There is nothing to convert. |

The rebind rests on one measured fact. A renamed unix socket path still reaches the same listener, and the old path stops answering. Measured on macOS 25.3 with a positive control on the old path. That fact is what lets the daemon find the same keeper at the thread socket afterward.

Ordering is the safety argument on every strategy. Every refusal is raised before the first mutation. On a rebind, a failed rename leaves the pane seated and served. A failed detach renames the socket back. On a handoff, the claims re-pin to the daemon before the old writer stops, and to the new writer after it is live. So the session never has two writers and never has none.

A hand-off can land while its row flip fails. Re-run the same command. It reclassifies from what is true, finds the keeper already at the thread path, and finishes. Nothing writes a journal, because the world is the journal.

The fingerprint is the keeper's LANE. A landed hand-off leaves no pane, so the pane listing stops naming the child. `fno mux pane keeper list` still names it, on the thread lane. That pair, no pane and a live thread-lane keeper on this row's child, is the half-converted shape. The classifier answers it with a plan whose only step is the row flip. Without that reading the re-run refuses for want of a pane. The refusal then points at `fno agent session resume`, which probes the row's keeper before anything launches: a keeper already holding the session answers Identify and nothing relaunches.

Conversion is not a portal. A portal moves the VIEWER and leaves the mux server hosting the process. `fno mux thread reseat` is that operation. Here the server stops hosting anything. Open a view on the converted thread with `fno mux thread <name>`.

Thread-to-pane is not built. `--substrate` takes only `thread`, and any other value refuses by name.

## Reviving an exited thread

A keeper thread whose keeper died (a reboot, a crash, a kill) reads `exited` and keeps its session id. `fno agent session resume <name>` brings the same conversation back on a fresh keeper. The contract decides which harnesses revive, never a name list: only a `[harness.<name>.keeper]` row that carries `resume_session_id` revives. Today that is agy and cursor-agent. The boot pass runs the same keeper revival for their rows. After a reboot the daemon plans them beside the claude rows, behind the same gate and reservation. pi and grok keep a refusal that names their keeper row and the hand form until each passes its restart journey. Flipping one later is a one-line data change made with its journey, under the gate rule below.

The revival (`crates/fno-agent/src/runtime/keeper_revival.rs`) asks the spawn gate first. The charge goes to the row's own parent, exactly as a fresh spawn is charged, and the revival waits at the slot cap like one. It probes the row's thread socket: a keeper already answering the same session id is already live, and nothing launches. A keeper that stays silent under the probe also refuses the launch, because silence never proves death. Then it starts `fno agent internal runtime worker --keeper` on the row's own `interactive_resume` form with the recorded session id. The keeper's Identify must name BOTH that id and that keeper pid. The revival holds the proof window before it flips the SAME registry row live through a compare-and-set. If the row carries a recorded permission mode, the revival replays it. With no recorded mode, it uses the lane default. The receipt prints the posture. Every refusal lands before the first mutation, so a failed revival leaves the row as it was and names keeper.log for the autopsy. `--message <text>` rides the keeper mail lane once the row is live.

The revival is the second launcher of a thread keeper. The first is the Rust spawn arm (`keeper_spawn.rs`). They share the worker binary, the socket path and the Identify contract, and now the launch step itself: `keeper_revival::launch_and_identify`. The spawn arm calls it with an `interactive_create` form. The revival calls it on the row's own `interactive_resume` form. Revival skips folder trust because the row's cwd was trusted at spawn.

## The gate rule

A `thread` row flips to true only in the same commit as a passing unattended restart journey. The journey is a dispatched worker that resumes into a fresh session, completes its task, and stops on its own; for a keeper lane it is the restart journey above, asserting a named pid outlived a named death. Flip the row early and the honest refusal becomes a spawn that accepts and then fails at launch. Until that commit lands, a false row records an fno backlog item. It never records a harness verdict.
