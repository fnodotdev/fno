# The first-turn watch: every spawn reports back

A spawn either reaches its first turn, or its caller hears where it is stuck, by 5 minutes after the call. The daemon arm `crates/fno-agent/src/spawn/spawn_watch.rs` owns this. It ticks every 60 seconds beside the first check.

On 2026-10-13 one machine logged 54 spawn resolutions in 4 hours and 5 launches. A queued spawn waited up to 600 seconds before its caller got an answer. A launch whose harness never started left a pending launch record, and the record's prune deleted it after 10 minutes with no word to anyone.

## What it watches

When an agent types a spawn or a native launch line, the PreToolUse Bash hook writes a launch record. The record names the caller's session and the call time, and it lands before the spawn gate runs. The watch copies each record into `<agents home>/spawn-watch/<key>.json`, so the prune loses nothing. The pending copy and the claimed copy of one launch share one key. The native lane writes a second record of the same call after the gate admits it. That record folds into the earlier watch from the same caller and harness, inside the gate's wait, so one launch keeps one watch.

Only a detached launch is watched: a `claude --bg` line, a spawn command, a pane run, or a dispatcher's record. A one-shot such as `codex exec` or `pi -p` is not watched. The caller's own Bash call waits for it and gets its answer there. A spawn with no launch record is not watched either. The mux composer has its own answer: its caller is the human, who sees Launched, Refused or Unknown. A daemon or advance dispatch that no agent typed writes no record either.

## The five stages

Each pass reads the world and names the furthest stage it can prove.

- **gate**: no worker row, and the gate holds no `worker:<name>` admission. A refused or abandoned call reads the same way.
- **launch**: the gate admitted the spawn, and no worker row exists yet.
- **adopt**: the launch printed its `backgrounded` head line, and no SessionStart adopt and no live roster row followed. The head proves `claude --bg` started a session. It does not prove the session still runs. The stage names the missing adopt, so a dead worker reads as one. The notice also carries the exit reading. For the head, the roster shows a terminal state, a row with no live process, or no row. No row means the session vanished before it left a trace. The notice ends with `claude logs <head>`, which prints the session's own last output. A roster that cannot be read proves no exit, and the notice says so.
- **harness boot**: a worker row exists, and it has no harness session id yet.
- **first prompt**: the session started, and its transcript holds no assistant line yet.

The fno worker row appears at session adopt, so a live worker can run for minutes with none. Before it names a claude launch stuck, the watch reads the harness roster (`claude agents --json --all`, every account root, at most once per pass). A live row that carries the launch's name gives the watch its session id. The watch then reads that session's transcript, so a working spawn reaches its first turn instead of an alarm. An unnamed launch has nothing to match on and stays as before.

Every exit that launched nothing closes the watch through `settle_unlaunched`. It sits at the client's choke points: admission, the preflights, the relay pin checks, the gate, the node guard and a failed pane. A spawn refused with `already-running` or `live-claim` never mails a stuck notice. A pane that falls back to a thread keeps its watch. If the far side answers a relayed spawn, with its receipt or with a refusal, the watch closes. An ssh failure or a timeout stays watched, because nobody knows. A launch that never returns stays watched.

The watch finds the worker row by its harness session id once one is known. Before that, it takes the first row the caller spawned on the same harness after the call. If the record has a name, the row must carry it too. A row one launch took is never matched to a second launch.

## The close at the call's end

Refusals that never reach the gate have no door above: a `--settings` parse error, a trust-preflight refusal, a cross-repo check that refuses before admission. Their records sat pending and mailed stalled at four minutes. The PostToolUse front's `spawn-watch-close` leg (`crates/fno-agent/src/runtime/hook/front/post_tool.rs`) now hands every finished foreground spawn call to `settle_ended_call` (`crates/fno-agent/src/spawn/spawn_watch.rs`). The close matches each pending record of this session whose stored command equals the call's, and judges it on its own evidence. The evidence is absence. No claimed child. No launch head. No live `worker:<name>` claim. No registry row born since the call from this caller on this harness. No twin record the launch machinery wrote, pending or claimed by now, born at or after this one. A record with none of that closes through `close_watch` with the answer `the call ended before any launch`. A piped refusal reads as a success, so the same judge runs on it exactly as on a failed call. Two spawns in one call store the same command text. When two records share the text, the twin test counts a twin only on a different stored command, and each record is judged alone.

Five calls keep their watch. A call that carries `backgroundTaskId` keeps it: the PostToolUse event fired at backgrounding and no hook fires at task exit, so the record stays. A refused background call still false-mails today. A later node can read the Stop hook's background_tasks array to cover it. A call that is interrupted, or whose visible exit code is 124 or more, keeps its watch. A killed call can have launched its worker before the kill. A real spawn that hangs must still mail at four minutes. When the watcher already notified a watch, it keeps its record. The mail has gone out. An answered stamp over the mail misstates the send time. A record whose harness is pi or omp keeps its watch. Those one-shots mint no registry row and no session id of their own (pi_ask.rs). So no evidence test can tell their success from a refusal. Their records stay open on every lane. The gap is named here until a lane of their own proves a launch. A relay with no receipt keeps its watch. The ssh hop can time out after the worker started on the other host. Only a call that returned its receipt closes through `settle_relayed`. The record keeps one of two relay marks: a `--machine` pin in the command, or a `--name` whose `@host` half the record stores unstripped. An automatically placed spawn carries no such mark, so its close rests on the evidence tests alone. That gap is named here.

## What the caller hears

Four minutes after the call, a launch with no first turn mails its caller once, from `fno/spawn-watch`. The line names the stage and the reading that proves it, for example `spawn quiet-otter: no first turn 4m after the call. Stuck at harness boot: worker row quiet-otter exists (Spawning) with no harness session id.` With the 60-second tick, the mail lands by 5 minutes. When that launch later reaches its first turn, one follow-up names the latency. A failed send retries on the next pass.

The watch finds the transcript under the ambient config root, then under every isolated account root. A worker on an isolated account writes only under its own root, so an ambient-only scan reads it as "no transcript yet". When the first turn is stamped before the stuck notice went out, the follow-up names both times and says the worker was running.

The gate answers inside the same bound. Its queue gives up after 240 seconds with the spawn's place and reason. When the gate refuses a spawn, the caller holds the refusal, so the client closes that launch's watch and removes its pending record. A named record from the native lane never folds into a settled watch. It takes the nearest earlier open one. The watch sends no second word about it.

## The measurement

The first model turn stamped at or after the call closes the watch. A synthetic assistant row is the harness's own error text (a model it cannot serve), never a turn. On 2026-11-12 two opus-route workers died at their first prompt with one synthetic row each. Each synthetic row closed its watch as a healthy 11-second first turn, and the caller never heard about the death. A resumed transcript's older turns do not count. The watch records `first_turn_at_ms` and `latency_ms` from the call, and emits one `spawn_first_turn` event. The event carries the name, harness, substrate, the machine hash, `latency_ms`, and `row_ms`, the time from the call to the worker row. Read it per substrate:

```bash
fno doctor event find spawn_first_turn --field substrate=thread --since 7d
```

A watch with no first turn after 2 hours closes. A closed watch file prunes after 24 hours.

## After the first turn: a prompt with nobody to answer it

A first turn proves the launch, not the run. On 2026-10-22 a thread worker waited 11 hours on an EnterWorktree permission prompt, with nobody near the host. A thread worker has no mux pane, so the lead check-in's pane scrape never saw it. The daemon arm `crates/fno-agent/src/runtime/prompt_wait.rs` covers that gap. It ticks every 60 seconds on every host, beside this watch.

Each pass reads `claude agents --json --all` under every claude account root. A row with a live process and a `waitingFor` that names a permission prompt is waiting. The listing gives no start time for the wait. So the first sighting is written to `<agents home>/prompt-wait/<short id>.json`. A clean listing without the row deletes that file, so the next prompt counts from its own start. A partial or failed listing deletes nothing.

Five minutes after the first sighting, the arm mails once, from `fno/prompt-wait`. The spawner hears it, then the nearest ancestor that holds a lead role. The worker row names the spawner. With no row, this watch's file names it. The mail names the host and the remedy: `claude attach <short id>`, then pick an option. With no spawner on record, the arm files one fleet task instead. The lead check-in reads the same files and prints one `WAITING ON APPROVAL` line per overdue worker.

A prompt never waits forever. Thirty minutes after the first sighting, the arm denies the prompt itself. While the user is away it denies at the first sighting. Away means outside `[user.working_hours]` in `[user].timezone`. Nobody is there to answer, so the prompt is not held. The arm types the deny key through the same menu reader as `fno mail ask --answer deny`. It never types an allow key. A macOS grant screen has no deny key and stays for a person. After a denial the arm mails the spawner and lead. It also files one fleet task named `prompt denied <short id>`, so the item is on the board in the morning. Claude Code answers a denial with a tool result that tells the model to stop and wait for the user. So a denied worker idles. The arm then types one follow-up turn with `fno mail send --raw`. The line is `/fno:target <node>` plus a note that the prompt was denied. If the worker's screen reads as an idle, empty prompt, the arm sends it. Until then the arm tries again on each pass. It restarts the worker's own node, and the worker takes a route that needs no approval or moves to other ready work. A worker with no node on its registry row gets no follow-up. A live probe confirmed it. A scratch thread called `EnterWorktree` on a worktree outside the fno base, which raises a prompt that no permission mode skips. After `fno mail ask --answer deny` the transcript read "Request interrupted by user for tool use" and the worker sat idle. The `--raw` lane then reported an injection path to it.

The same action denied twice for one node gets no more follow-up turns. The arm counts denials per node and prompt screen over 24 hours, whether or not the deny key was confirmed. A counter file it cannot read reads as at the limit. On the second it sends nothing and files one board task, `prompt repeated <node>`, so the worker stays idle until a person decides.

### Reaching the user from the phone

The parked-prompt line already rides the attention path, so a configured ntfy sink delivers it to the phone. Answering from the phone is not verified. Remote Control carries `--permission-mode` into the sessions it spawns, and it has a permission nudge event. No source in the vault says a phone can approve or deny a prompt on a `claude --bg` daemon thread. Proving it needs a phone and a Remote Control session, so it stays open until someone runs that check.

## A headless worker whose spawner died with it

A `--as headless` claude worker has no watch above. Its caller waits on it. When the reply has no return, the caller mails the spawner. That mail needs the caller alive. A 137 on a lead's Bash kills the caller, and the worker can die beside it. Then nobody mails the lead.

So the caller leaves a record before it waits. The record is `<agents home>/headless-exit/<name>-<child pid>.json`, so a respawn under one name never overwrites a record whose mail is still owed. It names the worker, the spawner, the node, and the pids of both processes with their start times. Only a worker that a `spawn-handover:<name>` claim binds to a node gets a record. When the caller sees the exit, it sends its own notice and deletes the record. The daemon arm `crates/fno-agent/src/runtime/headless_exit_watch.rs` ticks every 60 seconds. It waits while either pid still runs. When both are gone and the record still stands, it mails `fno/headless-exit` to the node's live lead. If the spawner is another row, it gets the mail too. A node with no live team still reaches the spawner. The exit code is lost with the caller, and so is any RESULT the worker printed. The mail says the worker ended unwatched and names the node claim to check. A record that cannot be delivered for 24 hours is dropped.
