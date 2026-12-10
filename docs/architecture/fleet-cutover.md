# Fleet cutover

Use `fno agent audit incident cutover` to move the fleet from one computer to another. It keeps the backlog, the event provenance and the history.

It rides the `incident` command because decision D1101 allows no new top-level command. The Rust entry is `crates/fno-agent/src/runtime/cutover.rs`, reached as an argument of `fleet-incident`.

## Save, on the source

```
fno agent audit incident cutover save [--out <dir>] [--idle-timeout <secs>] [--ignore <agent>]...
```

Run it from a plain terminal. If you run it from a fleet session, pass that session's name to `--ignore`. A session that is mid-reply blocks the wait.

The command does these steps in order:

1. It arms the fleet incident with every scope held (spawns, tests, merges, loops).
2. It waits until no registry row is `Spawning`, `Busy` or `Restarting`. The default bound is 600 seconds. At the bound it refuses and leaves the incident armed.
3. It stops the daemon with SIGTERM, then SIGKILL after the grace. If the daemon survives, the command refuses.
4. It copies every SQLite store under the state root with the SQLite backup API. The walk skips `cargo-build/`, `cache/cargo-build/` and `cutover/` and follows no symlink. It takes only files whose header reads as SQLite. An empty file such as the `graph.db` path anchor is not a store.
5. For each copy it runs `PRAGMA integrity_check` and compares per-table row counts with the live store. A mismatch refuses the whole save.
6. It checks that no daemon took the lock back during the copy.

The bundle defaults to `<state root>/cutover/<stamp>/`. It holds `manifest.json` and `stores/<path under the state root>`. The manifest records the user, `$HOME` and the state root. The receipt names each store, its backup path and its counts, then prints the target steps.

The source is read-only after a save. The incident stays armed, and a daemon that starts again reads the armed record and holds its sweeps. Until a shared store exists, do not clear it on the source.

## Restore, on the target

1. Copy the rest of the state root: `rsync -a --exclude '/cargo-build/' --exclude '/cache/cargo-build/' <root>/ <target>:<target root>/`.
2. Run `fno agent audit incident cutover restore <bundle>`.
3. Run `fno agent session restart` to start the daemon.
4. Run `fno agent audit incident clear --reason 'cutover complete'`.
5. Run `fno mux workspace restore`.

Restore checks every backup against the manifest before it changes anything. It moves each existing store aside as `<store>.pre-cutover-<stamp>` and never deletes it. It then installs the copies and checks the counts again.

## Another user or home on the target

State keys on absolute paths. The target can have another user and home, for example a save by bb16 with home `/Users/bb16` onto jnchoi with home `/Users/jnchoi`. The state root must sit at the same place under each home: `/Users/bb16/.fno` restores to `/Users/jnchoi/.fno`. Restore refuses any other layout.

Restore remaps the source home to the target home in three places:

1. Entry names under the state root. The space directories key on the canonical checkout path, so `spaces/-Users-bb16-code-x` becomes `spaces/-Users-jnchoi-code-x`. The same holds for any other entry whose name carries the home slug. An entry that already has the new name is moved aside as `<name>.pre-cutover-<stamp>`. The walk skips `worktrees/`, `cargo-build/` and `cutover/`.
2. Store paths. Each store installs at its remapped path.
3. Store rows. Restore rewrites each text value that names the home in the copy, before the install. A value can name it as a path (`/Users/bb16/...`) or as a slug (`-Users-bb16-...`). `/Users/bb16x` and `/Users/bb16-old` stay as they are. Triggers are off during the rewrite, so no trigger adds a row. Each external-content fts5 index is then rebuilt. The count check skips the fts5 shadow tables. A rebuilt index holds the same rows in another number of segments. The receipt prints how many entries were renamed and how many rows were rewritten.

Plain files under the state root keep their text: more than 24,000 files on the iMac name `/Users/bb16`, most of them logs and receipts. Git worktrees also store absolute paths in their `.git` files. So restore refuses until the source home resolves to the target home on the target. Make it a symlink first: `sudo ln -s /Users/jnchoi /Users/bb16`. m5max has this link already.

A bundle saved by an older fno records no home. Restore refuses it on a target with another state root. Run save again with this fno.

The rewrite reads every row of every store. Two stores on the iMac are about 2 GB each, so plan for some minutes.

## Claude Code transcripts after the move

Claude Code keeps each session's transcript in `~/.claude/projects/<slug>/<session id>.jsonl`. The slug is the session's cwd with every character that is not a letter or a digit changed to `-`. On m5max a session started in `/Users/jnchoi/c3po` writes to `-Users-jnchoi-c3po`. So after the move, every repo has a new slug. Copy the transcripts under it, so that a resume from the new cwd finds them.

On the source:

```
rsync -a ~/.claude/projects/ <target>:.claude/projects/
```

Then on the target:

```
cd ~/.claude/projects
for d in -Users-bb16*; do rsync -a "$d/" "-Users-jnchoi${d#-Users-bb16}/"; done
```

The loop merges into a directory that already exists, so sessions started on the target stay. It keeps the old directories too, so a session that a stored `/Users/bb16/...` cwd launches through the symlink also finds its transcript. The `"cwd"` fields inside each transcript still name `/Users/bb16`. The symlink resolves them.

`~/.claude.json` keys each project's trust and settings on its absolute path. The first launch in each repo under `/Users/jnchoi` can ask you to trust the folder again.

Restore renames the transcript dirs that sit under the state root itself, such as the ones the eval harness keeps.

## Not covered

- Mux servers, store keepers, the Codex app-server and pr-watch are not stopped by `save`. Their stores are SQLite files, so the online backup stays consistent. Their writers can still run until the daemon and sessions are down.
- Session processes on the source are not killed. After `save`, stop them yourself so nothing wakes and writes again.
