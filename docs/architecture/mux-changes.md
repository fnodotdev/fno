# The Changes view

`prefix+D` opens the changes of the focused agent's worktree in the file viewer's panel. The row menu's Diff opens it for any row. The view lists the changed files, shows the diff of the file under the cursor, lists the worktree's files, and commits the files you marked. Keys: [mux-keys](../mux-keys.md#inside-the-changes-view).

## Which directory

The client asks the server with `Command::ChangesDir`, because no one record names an agent's worktree. `crates/fno/src/mux/server/changes_dir.rs` answers in this order:

1. An agent that runs in its own pane: the directory of the pane's process.
2. A portal or a row with no pane, for Claude: the directory of the session's live process. When no process is left, the last directory its transcript names.
3. Any other harness: the directory in the registry row.

The registry row is not enough for Claude. A worker that moves into a worktree keeps its launch directory there, which is often the main checkout. A commit there lands on the wrong branch. So the server refuses three cases it cannot settle: a name two rows share, a directory that is gone, and a row that records none. A row on another machine names its host and stops.

## What it reads

`crates/fno/src/backlog/worktree_changes.rs` runs git at the top of the repository. The file list and the diffs come from one `git diff --patch-with-raw -z` run. An agent's write between two runs can put one file's lines under another file's name. Untracked files are listed with their content. Every read sets `GIT_OPTIONAL_LOCKS=0`, so it never takes `index.lock` from an agent.

- **Uncommitted** compares the working tree with `HEAD`, or with the empty tree before the first commit.
- **Branch** compares it with the merge base of `HEAD` and the remote's default branch. Agents commit as they work, so this is the tab to read for a finished worker.
- **Files** lists tracked and untracked files, without ignored ones.

The view reads on open, on `r`, on a click that gives it the keyboard, and after a commit. It does not poll. The desktop app's Changes card and diff view read their text through the same module.

## What a commit does

1. It reads the worktree again. If a marked file is not what the view showed, it commits nothing and names the file.
2. It runs `git commit --only` with the marked paths. Files that someone else staged stay staged and stay out.
3. It runs the repository's hooks and signing. It has no terminal, so a prompt fails at once and cannot take the mux's keys.

A refused commit keeps your message and your marks and shows git's words. It also takes a new file back out of the index. The commit has no time limit, because a killed git leaves `index.lock` behind. If you close the view, the commit keeps running. A notice tells you how it ended.

## Known limits

- Marking is by file, not by hunk. A marked file that was partly staged is committed whole.
- The message is one line.
- A write between the second read and git's own read still gets in.
- In a shell pane where you started an agent by hand, the view reads the shell's directory. An agent that then moves itself to a worktree is not followed. The title names the folder and the branch, so check it before you commit.
