# Changelog

Notable changes to fno, newest first. From 0.4.8 on, each release also has a page on [GitHub releases](https://github.com/fnodotdev/fno/releases). Run `fno --version` to check your installed version. Run `fno update` to upgrade.

Releases before 0.4.8 were built in a private repository. Their entries here summarize the release notes from that time. The pull request numbers in the notes up to 0.4.8 point at that repository, so this file leaves them out.

## [Unreleased]

### Added

* Added the setting `user.learn_from_conversations`, off by default. While it is off, fno keeps no words from the agent conversations it did not start and where no fno command or skill ran. Before, the background service read every Claude Code and Codex conversation on the computer and kept short quotes of the messages where you corrected an agent. While it is off, such a conversation also has no row in the You view or the Requests list, and no stop on an open correction. To turn it on, run `fno config set user.learn_from_conversations true` in your own terminal. Turning it off deletes nothing. PRIVACY.md lists what is read, what is kept, and how to delete it.

* fno no longer saves a readable copy of each Claude Code or pi session by itself. The new setting `user.save_conversations` is off by default, for every session. Claude Code and pi keep their own file of each conversation, so the copy was a duplicate. If you want copies that stay after they clean up, run `fno config set user.save_conversations true` in your own terminal. fno deletes none of the copies you have in `~/.fno/db/saved-sessions/`.

* Setup now says that it approved fno's own hooks in Codex, and where the approvals are.

* Added the attention ledger: `fno inbox attention-ledger` reports the week's orchestration tax. The lead checkin shows the numbers as one line. The weekly report lands under the vault reports dir.

### Changed

* Your configured spawn defaults now count. `provider`, `as`, `model`, `effort` and `permission_mode` under `agents.defaults` and `agents.profiles` reach `fno agent spawn` as if you had typed the flags, so values you set long ago start to apply. A typed flag still wins, and fno names each value it cannot apply. A project file can set only `effort` of these, and fno prints which file set it. A saved `permission_mode` that skips every check is named at launch, and a saved word the harness does not know is left out. A codex pane now takes `--effort`, and a typed `-c` is refused only for a key fno already sets.

* After fno update, run fno restart once, not fno restart --mux, which ends live mux sessions. Your agents keep running.

* Project config no longer changes agent launch protections. How an agent starts comes from your own config and the command you type. fno prints one line for each project setting it leaves out. To keep such a setting, put it in your own `~/.fno/config.toml`.

* `fno backlog update` reads only the rows and plans its change can affect. A write that lost a race repeats only that small read. Before, each update read the whole backlog and opened every plan file. After a hand edit moves a plan to ready, its node is offered at once.

* A claude worker on a local provider now auto-compacts near 130K tokens. Local means a loopback, private-network or `.local` base URL. `model_routing.extra_env` still overrides it.

* Folded the fno-homes crate into fno-proto's `homes` module. fno now depends on fno-proto unconditionally (optional = true is gone and the `app` feature no longer gates it). The resolver API is unchanged: `ClassHome`, `class_home`, `class_home_fast` and `default_class_home` now live at `fno_proto::homes`. The crate never published to crates.io, so no downstream can break. The crates.io line restarts at 0.0.1 for fno-proto and fno-mail. The old versions get yanked.

* Renamed the docs stamp action `fno do docs bind` to `fno do docs link`. The old word is a shell builtin. Claude Code refuses a worktree-isolated session's command whose string names it. The stamp step was refused in every isolated worker that owed the step. The new spelling is the only one the help names. The old spelling stays one release as a hidden alias that dispatches to link. Skills, help lines and the docs step carry the new name. The docs step names the hand-stamp route while an installed binary predates the rename.
* Backlog filing stages the node facts. `fno backlog idea` and `fno backlog add` file with the coarse `--audience` and `--why` alone. At scoping, `--done-means` and a customer node's `customer:<persona>` become required. The move to ready, a blueprint, and a target start refuse an unscoped node. Each refusal names the flag that supplies the missing fact. Help for `idea`, `update`, the outstanding ask, and the decide door states which fields hold at which stage.
* The builtin visual paint list covers the desktop app. An `fno-app` UI PR now carries the same look evidence a mux client PR takes. The CI selector answers paint the same way. The gate list also re-reads `crates/fno/src/ui/band_remap.rs` after the module regroup renamed it. The CI list had tracked the rename and the gate list had not.
* Renamed `fno-agents` to `fno-agent`: the crate, the three binaries (`fno-agent`, `fno-agent-daemon`, `fno-agent-worker`), the release tarballs and the `FNO_AGENT_*` env vars. The `fno agents` command group is now `fno agent`. The old names still work for one release. `fno agents` is a hidden alias. The installer and `fno update` link each `fno-agents*` name to its new binary. In each fno binary, a set `FNO_AGENTS_*` var fills its unset `FNO_AGENT_*` name. Shell hooks read only the new names.

* The stranded sweep no longer pushes a branch, to any remote. It pushed idle branches with unfinished work and no PR, also to a public origin. It now keeps each such head under a local `refs/fno/salvage/` ref. The cost: fno makes no off-machine copy of unfinished work. To get one, push the branch yourself. `fno doctor` names the dead git key `fno.salvageRemoteMirror` and the command that removes it.

### Fixed

* Each Codex tab you open by hand now binds its own pane, also when the tabs share one Codex app-server, so mail for a session goes to that session's tab.

* Claude Code's plan mode works again after you install fno. Before, fno refused the plan file, and the approval screen showed no plan. A `docs/plans/` file of your own is also free in a project fno does not manage.

* OpenCode edits name their file to the guards. Before, a second OpenCode task was refused edits in its own task folder. A patch is judged once for each file it names.

* An answer to a question from OpenCode is never typed into another agent's pane. When an answer cannot be delivered, fno says it did not arrive and to type it in the agent's window. When fno sends it but cannot confirm it, fno says so and asks you to look in the window first.

* Known issue: an answer to a question from OpenCode still does not reach OpenCode. Type it in the OpenCode window.

* One Claude session row with no id no longer stops revival, removal and cleanup for good. If the row has a session id, fno names it by that. If it has none, it holds these jobs back only while its process is alive. A warning names the row and its account. Before, the main account dropped such a row without a word. A live session then read as gone.
* The automatic WIP commit at the end of a session leaves out build and package folders. It takes at most 500 new files and 20 MB. One such commit held 14,331 files of a cargo home. The files stay on disk, and the commit message counts them.
* Every line a daemon arm types into a session now starts with the sender and mail id header. `fno agent session resume --from-name` adds it, and so do the codex wakes and the fleet all-clear.
* A daemon wake that falls back to `resume` now starts with the sender and mail id header. It landed as bare text and read as words the user typed. A wake for a withdrawn question carries the closer's reason. A session whose node is done gets no wake.
* Fixed the merge door's main-repair exemption. A PR whose own node carries the `main-repair` tag merges through a red main again. The hold's graph slice returned a tags-less projection row for the node. The gate refused the PR while naming that same tagged node as the declared repair lane.
* `fno inbox operator ack` and `fno inbox user ack` now refuse an unknown turn id. A typo exited 0 and wrote a ledger row that disposed nothing. The ask read as done while the real turn stayed pending. The refusal names the unknown id and lists the nearest open turn ids.
* `fno doctor` and `fno config setup run` no longer name `launchctl` off macOS. fno raises its own open-file limit once, at start, so every worker and thread it runs already sees it. When the machine's own ceiling is too low, a fix still shows up, and it now works on Linux.
* Off macOS, the PR-watcher's arm rows and `fno doctor` no longer name `launchd` or offer its macOS-only repair. Both now say plainly that the PR watcher's schedule exists on macOS only.

## Preview releases (0.0.x)

The public repository restarts the version line at 0.0.x. The private-repository previews below ran 0.1.0 to 0.4.9. Decision D3437 (2026-11-16) postponed the v0.1.0 public launch, so releases continue on v0.0.x stamps of current code.

## [0.0.25] - 2026-12-27

fno is now one program, so an install takes less space. An old spelling of a command no longer runs: it stops and names the new one. The machines that share a backlog no longer undo each other's changes. A worker keeps the access it was started with. On Linux, sandboxed Codex workers run commands again.

### Smaller

- A release holds one program, `fno`. `fno-agent` is now a link to it, and works as before. On Apple silicon, an install goes from 135 MB to 116 MB. On an Intel Mac, it goes from 156 MB to 132 MB. On Linux it goes from 164 MB to 138 MB (x64) and from 133 MB to 112 MB (arm64). The download is about 23% smaller, for example 49 MB instead of 64 MB on Apple silicon. On an Intel Mac, each start of `fno-agent` takes 2 to 4 ms longer (#1848, #1877).
- The plugin for Claude Code and Codex goes from 21 MB to 8 MB. It carries only the docs pages that its own files name (#1828).

### One spelling for each command

- An old spelling that you type now stops, prints the new one and runs nothing. The calls that fno's own hooks and apps make still work (#1861).
- Usage and error lines name the command that you can type (#1871).
- `fno doctor` names a scheduled macOS job that still uses an old spelling, with the command that rewrites it (#1861).

### A backlog shared by several machines

- A change that fno confirmed stays. Before, a change by another command or machine to the same item was able to erase it. A busy main machine was too (#1831, #1834, #1837, #1839).
- When two machines change the same field, the first value stays. The session that wrote the other value gets a mail with both (#1837).
- Changing one item no longer changes the stored status of another, or rewrites its parent (#1833, #1842).
- `fno agent claim backlog check` names the rows that only one machine holds. With `--send`, it sends the ones that nothing contradicts (#1841).

### Workers

- A Claude or Codex worker keeps the access it was started with, also after a restart or new mail. If that access is unknown, the session does not start, and you see the reason (#1838, #1840, #1843).
- Sandboxed Codex workers on Linux run their commands again. They failed since 0.0.22 (#1850).
- Sandboxed Codex workers reach fewer local sockets, on macOS and Linux. Each one has its own temp folder, in `$TMPDIR` (#1829, #1835, #1851).
- If Codex cannot run commands on your Linux machine, the start of a worker says so, with the reason. `fno doctor` prints the fix (#1854).
- `/fno:` commands work in a headless OpenCode worker, also with OpenCode 2.x (#1832).
- A Codex pane that you start with `--yolo` or `--permission-mode` opens. Before, it closed at once (#1854).
- `fno agent session resume` prints the folder it chose. If the old folder is gone, it uses the checkout above it, or else the folder that fno recorded (#1872).
- While a pull request of a worker is open, a worker that waits for your answer stays in the list. fno no longer wakes it for nothing (#1860, #1862, #1867, #1874).

### Reviews and merges

- If Claude Code's permission check refuses a review or its record, `fno do pr merge` refuses the merge. To clear a refused record, the same session reviews again, or you allow it. Only you can clear a refused review (#1817, #1821, #1825).
- When you approve a screen in the chat, the pull request no longer asks you again (#1869).
- A hold on one pull request no longer ends because another pull request of the same item merged (#1824).
- `fno do pr push` no longer stops a slow push after 5 minutes. The whole command has 15, and `--timeout` can raise that (#1857).

### The mux and the web page

- A new board, Thoughts, ranks what you asked for across your sessions. It shows how often you asked and what came of it. You find it in the mux HQ feed and on the `/hq` web page (#485).
- Worker rows show a mark for the kind of work. Token counts use one format. The empty prompt names its pickers (#535).
- A second mux server restores only its own workspaces, and `fno restart --mux` reports each server by name (#1866).

### Install and Linux

- If the installer finds no agent program, it says so and names three: Claude Code, Codex and OpenCode. It ends with one next step (#1847).
- On Linux, setup and `fno doctor` no longer suggest macOS tools. fno raises its own limit for open files (#1847, #1853).

### Experimental features

Two features are still in progress, and both are off. Turn one on in the mux: open the menu, choose settings, then the Experimental tab. Your choice is saved.

- Pane share: copy a link that lets another person watch one pane.
- Other machines: the sidebar groups your sessions by machine and shows the ones on your other machines.

### Before you update

- Change old command spellings in your scripts first. An old spelling there stops with exit code 2 and runs nothing (#1861).
- For a sandboxed Codex worker, `/tmp` is read-only. Temp files go in `$TMPDIR`. Docker, tmux and Postgres by its socket do not answer it. On Linux, neither do Podman and `systemctl --user`, and `git gc` fails there (#1835, #1851).
- A sandboxed worker reads review results only for projects in your fno config. Add your main checkout under `work.workspaces` in `~/.fno/config.toml`, or run `fno config setup run`. Without that, its review coverage reads "not measured" (#1852).
- A Claude session whose settings file is gone does not start again. The message names the file (#1843).

### Known limits

- On Ubuntu 24.04 with its default settings, Codex's own sandbox cannot start. `fno doctor` prints the fix.
- The schedule that watches pull requests runs on macOS only (#1853).
- An OpenCode worker starts and does its task, but fno does not list it or send it mail yet.

## [0.0.24] - 2026-12-26

On a Mac, fno takes about a quarter less space on disk. Old spellings of a command now tell you the new one. fno tracks work only in projects where you chose it, and looking at fno no longer changes your session. From a phone on your tailnet, you can read chats and answer questions. Much of the rest makes workers, mail and cleanup do what they say.

### Smaller and quieter

- The two binaries together go from 184 MB to 135 MB on Apple silicon, and from 203 MB to 156 MB on an Intel Mac. On Linux they go from 180 MB to 164 MB (x64) and from 146 MB to 133 MB (arm64). Every build is now stripped, and its symbols ship as a separate file. The download changes little (#1726).
- The plugin for Claude Code and Codex is now a copy of 21 MB without the source code and the tests. Before, it was the whole repository, 106 MB (#1745).
- `fno --help`, `--version`, `update`, `doctor`, `config` and setup no longer join your session. On a machine where nobody has used fno yet, the hooks add nothing to the agent's context. You see one install line, once (#1743).
- A rule that only informs prints once per session. It prints again when its words change, after a compaction, or when you switch projects (#1724).

### Choose what fno tracks

- fno files work items by itself only in a project where you turned tracking on, or in work you start with a command such as `/fno:target`. Installing fno, using the mux or sending mail does not turn it on (#1747).
- The working-style step of setup asks two questions, not four. Its default agent is one that you picked or that is on your machine (#1746).

### One spelling for each command

- An old spelling that worked in 0.0.23 prints the new one, then runs as before. For example, `fno backlog move done` says that it is now `fno backlog done`. Old spellings go away after one release (#1723).
- `fno whoami guide`, `fno whoami status` and `fno whoami --json` now answer. Before, the first gave an error and the other two printed something else (#1752).

### Small tasks take a shorter path

- `/fno:target` on a small task that is fully specified reads one short reference. Review and the finish checks stay the same (#1757).
- `fno do target start` ends with what is still owed and the one next step (#1750). `fno do pr status` also names one next step (#1760).
- A length that you ask Blueprint for is now a limit (#1798).

### Pull requests and merges

- `fno do pr status` does less work each time. It starts fewer programs, and it remembers answers that did not change (#1782, #1787, #1793).
- The settings that decide whether a pull request may merge come from your main checkout, then from your global settings. A worker's own copy does not change them (#1783, #1786).
- A pull request that a worker opens is linked to its work item at once (#1788).
- fno finds a plan by its name when the plan was written on another machine (#1761).

### Workers and mail

- A Claude worker in the background no longer opens a question that nobody can see (#1758).
- Mail opens a quiet Codex worker again. A worker that you stopped stays stopped until you open it with `fno mail ask` or `fno agent session resume` (#1729).
- Mail reaches a session that moved to another machine (#1784, #1795). Mail or a reply to a session that fno has no record of is refused, and no longer reads as delivered (#1780, #1784).
- A notice about an idle pull request goes to the project's lead, or to its owner when there is no lead (#1789).
- When fno picks a machine for a new worker and that machine refuses the login, the worker starts on this one. A machine that you name still gives an error (#1741).
- `fno mux pane wait --json` tells success, failure and unknown apart (#1765).

### Cleanup and the daemon

- Finished Claude sessions leave the agent list sooner. A session whose last message asks you a question stays for up to 72 hours (#1744, #1775, #1781, #1797).
- Cleanup right after a merge keeps a worktree that holds a second repository, unless that repository is in an ignored folder (#1773).
- After a reboot, fno's own timer no longer cuts off the start of the daemon (#1640).
- The mux looks in far fewer folders for chat history (#1737).
- `fno uninstall` waits a moment for a program that is still closing, so a clean uninstall no longer reports an error (#1755).
- Setup tries the Claude Code plugin install a second time after a failure. If it still fails, setup names the step and the command that finishes it later (#1806).
- A new or compacted session no longer shows the start notices of another session (#1769).

### The mux

- The backlog board has one Project label that says which projects you see (#1564).
- Chat previews in Messages show bold text and code as such (#1506).

### Read and answer from your phone

- `/phone/app` shows your open questions first, then your sessions. You can answer a question, and read a chat from this computer. Permission requests are still answered at the computer, and you cannot send messages to agents from the page yet (#1595).
- The page is off until you set it up. The phone and the computer must be on the same Tailscale network. Add the phone's Tailscale login to `web.invites` as an owner with scope `*`, start `fno mux serve --web --attention-api`, and publish it with `tailscale serve`. Once it runs, `fno mux serve --web --status` prints the address to open. The [web view guide](https://github.com/fnodotdev/fno/blob/main/docs/guides/web-view.md#use-it-from-your-phone) has the commands.

### Experimental features

Two features are still in progress, and both are off. Turn one on in the mux: open the menu, choose settings, then the Experimental tab. Your choice is saved.

- Pane share: copy a link that lets another person watch one pane.
- Other machines: the sidebar groups your sessions by machine and shows the ones on your other machines.

### Before you update

- If fno filed work items for you in a project where you never chose tracking, it stops now, unless a work item there has a linked pull request. To turn tracking on, set `project.id` or `backlog.id_prefix` in the project's `.fno/config.toml` (#1747).
- If you use an old command spelling in a script, change it now. It still runs in this release (#1723).
- If your Git settings ask for submodules, fno leaves them alone. A checkout by fno does not update submodule files, so run `git submodule update`. `fno do pr push` prints a line that says it did not check them (#1805).
- A merge now stops when the plan of the work item is not on this machine. Before, that was only a warning (#1761).
- In a repository that lies inside another one, fno's Git stops at a setting that fno does not know. It names the folder and the setting (#1774).
- To install the small plugin in Codex, use `codex plugin marketplace add fnodotdev/fno --sparse .agents/plugins`. Without `--sparse`, Codex downloads the whole repository (#1745).

### Known limits

- On Linux, a sandboxed Codex worker cannot run any command. This started in 0.0.22, and the next release fixes it. Ubuntu 24.04 is an exception: with its default settings, Codex's own sandbox cannot start there, and the next release does not change that. Until then, also on Ubuntu 24.04, `fno agent spawn -H codex --as headless --yolo "<task>"` works. That worker has no sandbox, so use it only for a task that you trust with your whole account.

## [0.0.23] - 2026-12-25

52 merged pull requests since v0.0.22. This is a small release that makes everyday work more reliable. `fno do pr status` answers much faster. A Codex worker keeps working after fno or Codex updates itself. `fno uninstall` leaves nothing behind. Your question list holds only what you can answer. Much of the rest makes the daemon's background jobs finish in the time they get.

### Pull requests and CI (about 8 PRs)

- `fno do pr status` answers from its cache in about 0.15 seconds. Before, it took about 1.5. A full read of a large PR went from 21 seconds to under 9 (#1698, #1721).
- Fixed: a PR sometimes read as green before all its CI runs had started (#1676).
- Fixed: fno tests how a PR merges with main. For a PR behind main, that test answered `unknown` and stopped nothing (#1714).
- After a daemon restart, fno no longer reads every open green PR again (#1704).

### Codex (about 5 PRs)

- A worker with limited permissions now keeps working after an update of fno. It resumes and takes mail as before (#1697, #1718).
- When Codex restarts its server, an open worker pane comes back by itself, with the text you had typed (#1707).
- A worker with limited permissions can no longer change repository settings (#1667).

### Questions, mail and leads (about 10 PRs)

- A worker that is blocked asks its lead. It no longer puts a card on your list that you cannot act on (#1691). After you lift a hold, the card about it closes (#1696).
- A worker that waits on your answer no longer sends reminders to its lead (#1720). A worker that resumes under a new session id still gets its wake-up (#1713).
- fno stops mailing a session that is gone. One had 248 copies of the same two questions (#1670, #1701).
- A lead's check-in names everything that is missing in one message. It offers outside work only after the lead's own work has an answer (#1699, #1703).

### Agents and sessions (about 7 PRs)

- `fno agent session resume --route` moves a session to another model, or brings it back on its old one. Before, a failed move sometimes left it stopped (#1690).
- A new worker that takes over unfinished work now owns it fully, so its own finish checks apply (#1717).
- fno no longer pushes unfinished work from an idle worktree. It keeps a local copy in Git, under `refs/fno/salvage/` (#1694).
- The watchdog no longer wakes a session that waits on a person. It now finishes the restarts that it starts (#1680, #1715).
- This machine no longer shows as offline on the fleet map while it is up (#1675).

### Install, update and uninstall (about 6 PRs)

- `fno uninstall` now also removes Claude's copy of the plugin, fno's cache folder, and a background agent on macOS. CI runs a full install, uninstall and reinstall on clean Linux and macOS machines (#1716).
- A lead or you can hold all automatic updates on a machine. Your own `fno update` shows the hold and still runs (#1722).
- An update installs the plugin from the same build as the binary. Before, new scripts sometimes ran beside an old binary and failed (#1681).
- Stable releases publish written notes, and will not start without them (#1711).

### Less work in the background (about 15 PRs)

- The worktree cleanup gets through its whole list. On one Mac with 599 worktrees it had not finished since 5 December (#1671, #1719).
- The size limit on Rust build folders works again, also with cargo 1.100. It keeps a folder that a build is using. One run removes at most 24 GB (#1677, #1683, #1692).
- The daemon keeps fewer copies of rules, questions and check-ins in memory (#1685, #1687). A backlog pass that changes nothing writes nothing (#1705).
- `fno doctor` shows the last finished pass of each daemon job. Before, it called jobs late that were on time (#1688).

### Experimental features

Two features are still in progress, and both are off. Turn one on in the mux: open the menu, choose settings, then the Experimental tab. Your choice is saved.

- Pane share: copy a link that lets another person watch one pane.
- Other machines: the sidebar groups your sessions by machine and shows the ones on your other machines.

### Before you update

- `fno backlog intake` needs `audience`, `why` and `done_means` in the frontmatter of a plan that makes a new item. It names what is missing (#1712).
- Help and docs now teach one spelling for each command, for example `fno mail`, `fno update` and `fno restart`. The old spellings still work in this release (#1695).

## [0.0.17] - 2026-11-20

The first 0.0.x stamp that carries its own notes: 80 pull requests since 0.0.16. The mux gains a settings page that edits config.toml through a searchable list. Backlog node ids turn sequential in two waves, and `fno doctor migrate ids` moves the old hex ids over. The fno home shrinks: class homes move outside the state root, and every growing store gains retention. fno-app gains the cmd-k palette, cmd-f find, resizable split panes, blocked and done agent alerts and a universal macOS binary. A tailnet door lets a paired phone read the fleet. ([release notes](https://github.com/fnodotdev/fno/releases/tag/v0.0.17))

## [0.0.16] - 2026-11-16

The rc1 code (`befc6642`) stamped 0.0.16, so the Claude Code plugin and fno.sh install a current build before the v0.1.0 launch. ([release notes](https://github.com/fnodotdev/fno/releases/tag/v0.0.16))

## [0.0.15] - 2026-11-14

The v0.0.15 release body carries the v0.4.9 notes. The [0.4.9] entry below describes its content. ([release notes](https://github.com/fnodotdev/fno/releases/tag/v0.0.15))

## Internal previews (0.1.0 to 0.4.9)

Every entry below this heading came before the public launch.

## [0.4.9] - 2026-11-13

135 pull requests since 0.4.8. The headline is fno-app, a desktop app for macOS.

### Added

* Added fno-app, a desktop app for macOS. It is a thin client over the mux. It has a chat view, an Extensions view for plugins, and the orchestration board. The release ships it signed and notarized, and the app follows the macOS appearance.
* Added `fno agents session move`, which carries a live session to another machine.
* Added oh-my-pi (omp) as a harness beside earendil pi, and the claude hook chains on pi.
* Added opencode 2.x support. Serve runs beside 1.x, thread workers run under your grants, and a portal pane shows the live TUI.
* Added multi-stroke key chords in the mux, and Alt-prefix keys like tmux. The footer reads the live keys and names the prefix once.
* Added the HQ launch screen to the mux. It is always on, and the empty state paints the animated F[no] mark.
* Added mod slots. `fno mux graft` realizes a slot, and mods and layouts install by URL from the gallery.
* Added a scrollback cap of 10,000 lines per pane, with pane memory you can measure.
* Added a Visual Log reader owned by the fleet, with Approve and Change buttons on the log.
* Added one chat event type and a ChatTail stream shared by Claude, Codex and opencode.
* Added a command center in the client. Added an exchange picker that lands a pane on the exchange's row. Added a launchd agent that keeps the web bridge up across reboots.
* Added opt-in telemetry: a daily usage report and a PostHog event journal. The always-on install count is retired.
* Added the Homebrew tap fnodotdev/homebrew-fno.
* Added `fno backlog find --tag` and `--related`, with a tag vocabulary and a backfill command.

### Changed

* Changed the release to ship no PyPI wheels and to need no PyPI token. The GitHub Release keeps the tarballs, their sha256 files, `fno.sh` and `fno-release.json`. Old wheel installs keep their path: `fno update` upgrades the frozen wheel, then moves the install to the binary install.
* Changed the mux grid to run on the Rio terminal engine.
* Changed every fno refusal to name fno, a way out, and an override, and gate refusals land a spawn_gate_refused row.
* Changed the merge gates to refuse a red head everywhere. A head with no completed CI run reads unmeasured, never green. A paint PR with no recorded look holds the merge.
* Changed the plugin catalogs to pin the fno entry to the release tag. The stable branch and the nightly plugin are gone.
* Changed the release to sync crate versions after promotion on its own.
* Changed the setup wizard to open at the end of install and on the first bare `fno`.
* Changed a mail hold to carry an end instead of lasting until cleared.

### Fixed

* Fixed `fno update` failing on a slow install. It warns instead, the heal arm reads the registered checkout, and the cargo route installs the sibling crate.
* Fixed `fno` failing in the same session that installed the plugin. Fixed the dev stage registering under a name `/plugin marketplace add` cannot see.
* Fixed daemon wakeups. A missed lead beat now wakes only the idle lead. Burn-watch reads the worktree the node claim names. The boot revival skips a worker a stop command stopped.
* Fixed a worker name held by an idle spare, which blocked reuse of that name.
* Fixed the script gate refusing read-only git lines and misreading commented-out lines. The bug blocked the plan validator and the review emitter in worktree sessions. The gate now refuses a push pair only.
* Fixed headless one-shots lingering in the registry and the mux after they end.
* Fixed mux rendering: full-block cells paint without seams, and inline attach states truecolor over ssh.
* Fixed spawn builders ignoring the positional boundary. A bad bootstrap is named at session start. Dispatch resolves a node's checkout through the work map.

## [0.4.8] - 2026-11-11

The first release from this public repository. 94 pull requests since 0.4.7.

### Added

* Added named sandboxes: one sandbox holds its own fno root, mux, and claude and codex homes.
* Added a setup wizard that asks about you and writes the config keys.
* Added Muse Code as a target for the fno skills install.
* Added `fno do ci tier`, which prints the last CI tier pass.
* Added `fno do ci tier promote <pr>`, which raises the node of a PR one priority step.
* Added a rule book view in the client that groups standing law by section.
* Added a client view that groups your asks by topic.
* Added completion in the composer for `+flag` and `:value`, and a live line that shows what will run.
* Added saved composer sets that you apply by digit 1-9.
* Added a + on each workspace header that opens that workspace's draft card.
* Added revival of claude thread workers that a daemon restart drops.
* Added stuck-session readers in the mux that name the cause and the command that fixes it.

### Changed

* Changed decisions and questions to share one record and one D number.
* Changed backlog output to print node numbers beside the hash.
* Changed spawn to refuse a model that no lane serves.
* Changed the merge gate to judge plan and project fit before it merges.

### Fixed

* Fixed a leaked owner lease killing the daemon or the children of a pane.
* Fixed the libsqlite3-sys CVE by moving to rusqlite 0.41.1.
* Fixed a cancelled CI run taking a passing run's slot.
* Fixed later stops of a finished target re-running the stop gate.

## [0.4.7] - 2026-11-08

About 140 pull requests since 0.4.6.

### Before you upgrade

* 0.4.7 ships only as a binary. On a wheel (pip or uv) install, `fno update` moves you to the binary install in one step. PyPI keeps a bridge wheel so the move keeps working.
* An install older than 0.4.5 updates to 0.4.6 first. Then run `fno update` again. If `fno update` refuses, it names the fix.

### Experimental features

The three experimental features from 0.4.6 stay off by default. The other machines feature adds a Remote hosts tab that adds a host by name.

### Added

* Added zoom, next pane, last pane, last tab and swap pane commands in the mux.
* Added mux rows that show the cargo build state of each session.
* Added spawn across machines. `--machine` pins the relay host, and a spawn with no pin takes the least-loaded host.
* Added a mid-task consult: a worker asks a stronger model one bounded question.
* Added a model change on a live claude session.
* Added a team-wide model spend ceiling with child session meters folded in.
* Added enforcement of the per-account spend cap. Set `cost_cap_usd_per_session` on an `[[accounts.records]]` entry. A target run then ends with a `Budget` termination at the cap. With the key unset, there is no cap.
* Added a boot pass that revives keeper threads after a reboot. It re-seats leads before the fleet sweep can end them.
* Added one list of your asks and the answer each got. A filed question raises the need-input flag of the row that asked.
* Added a push to the Claude app for each filed question. One line holds the question number, the decision and the recommended option. A tap opens the session to answer.
* Added a family graph view in the mux and the backlog web board.
* Added evals tools: a session label table, a judge calibration gate and the go-N fixer.
* Added bounded local failure traces with user profiles you can edit.
* Added signing for macOS. Release binaries are signed and notarized, and `fno update` signs every Mach-O file it places.
* Added a new workspace form with a name, a folder and a Link a folder action.
* Added workspace cards that put pinned cards first, with a group-by-lead toggle and a named sort.
* Added node and PR columns that fill together and show names, not raw ids.
* Added the claude guard chain on agy and pi. One pretool host runs the same guards for both harnesses.
* Added failure recording with a preview of the public GitHub report.
* Added a Messages view that shows same-machine mail from other machines.
* Added an owner lease for the fleet org board. Fleet workers carry an owner tag, and the sweep reaps any tagged orphan.

### Changed

* Changed fno to one Rust binary. The Python runtime is deleted, and `fno update` moves a wheel install to the binary.
* Changed questions and decisions to print and accept the short number only.
* Changed the mux to add a remote host by name from the Remote hosts tab, with one bounded probe.
* Changed `fno backlog idea` to print a prior-work search before it makes a node.
* Changed the repo rename map to ship as defaults. The doctor names plugin registrations that use an old name.
* Changed codex workers to keep fno hooks across a plugin update.

### Fixed

* Fixed placeholder GitHub endpoints that used up the user token. Repo config now resolves first.
* Fixed grant doors that accepted claims without positive human proof.
* Fixed answers to the permission prompt of a thread worker with no TTY.
* Fixed a mail or resume turn that lost the sandbox of the codex thread.
* Fixed session identity. A re-register binds the restarted pid, and one name per session wins.
* Fixed a lead hand-off. The successor now gets the seat charge and the reports.
* Fixed attention sinks that dropped delivery. Dropped questions retry, and a dead sink raises an alarm.
* Fixed the retired opencodev2 wrapper. Plain opencode runs 2.x.
* Fixed the release channel to follow the install receipt, not the current folder.
* Fixed a plugin update on a wheel install. The move to the binary install now starts even with no `~/.fno/install` folder.
* Fixed the whole-graph publish to compute before it locks.
* Fixed portal viewers that drifted off their session ids. Parked prompts now show as Needs input rows.

## [0.4.6] - 2026-11-06

About 300 pull requests since 0.4.5.

### Before you upgrade

* Upgrade to 0.4.6 before 0.4.7. On a wheel (pip or uv) install, `fno update` now moves you to the binary install. 0.4.7 removes the wheel, so this release is the bridge.
* The state folders moved. Durable and mail state now live under `db/`. Bin, migrations and latches fold under install and state. `fno update` moves them for you.

### Experimental features

Three features ship switched off. Each is a toggle in the mux: open the menu, choose settings, then experimental. The choice persists. Turn a feature off the same way.

* Fleet org board. A command center in the sideline shows the fleet and its machines. It also shows the leads on each machine and their seats. From the Fleet tab you can peek, view and spawn on another machine. Turn on `fleet org board`.
* Pane share. Share the focused pane and copy a join link. Press prefix+X in a pane. Press it again to copy the link again. Turn on `pane share`.
* Other machines. The sideline groups sessions by machine. Enter on a row from another machine opens that session in a portal. A remote row looks and acts like a local one. Turn on `other machines`.

### Added

* Added PR review in the mux. Open a PR diff as a split beside the chat pane, and send line comments as one blocking finding.
* Added drag-to-resize for the review split, the file panel and every client split, plus a resize chord.
* Added key presets, including a tmux preset. `keybindings.json` holds the preset and your key overrides.
* Added a Decisions table to audit, retract, overrule and mark rulings reviewed.
* Added shared epics. An epic can publish one GitHub issue, and fno keeps its checklist. A `/claim` comment adds a line to it.
* Added a shared backlog for teammates.
* Added law strength. A narrower, newer law wins, and a rule that ends soon says how to renew.
* Added `fno law renew`, `law set --until`, and a signed user certificate that proves who records a wide law.
* Added `fno rules explain`, which says why each rule applies.
* Added an evals gate. Skill, hook, Rust and CLI changes are gated on golden tasks.
* Added `evals/` folders in skills. Tests can grade a fix: fail to pass, and pass to pass.
* Added `fno do show`, `fno do diff` and `fno do feedback`, which drafts a redacted upstream issue.
* Added spawn guards. New target seats wait while open PRs exceed `agents.max_open_prs`. Build workers refuse under a free-disk floor.
* Added D and Q numbers on every row. Every id door accepts a number.
* Added answer buttons in the web question drawer.
* Added `fno accounts` usage reads from the logins already on the machine.

### Changed

* Changed `fno mail` to a root command, and retired the mail note lane.
* Changed the PR watch tick, the agent sweeps and the last Bash guards to Rust. The Python packages are deleted.
* Changed GitHub reads to use the fnodotdev GitHub App. With the app set up, machines share one API quota.
* Changed `fno do pr push` to run `cargo fmt --check` on changed crates.
* Changed a PR closed unmerged to move its node off `in_review`.
* Changed `fno backlog` to refuse a `details=` replace that halves the stored text.

### Fixed

* Fixed the mux Messages view freezing, and arrow keys in typed-field overlays.
* Fixed auto-merge being disarmed by a timed-out hold read.
* Fixed CI reads to pin to the pushed head with `--expect-head`. A cancelled GitHub-native run no longer reads red.
* Fixed the reaper keeping stopped rows. A dead mux session row now revives in place.
* Fixed Dependabot alerts, and hardened subprocess capture files.

## [0.4.5] - 2026-10-31

397 pull requests since 0.4.4. The accounts commands and the role resolver move from Python to Rust.

### Added

* Added every `fno accounts` command in Rust: list, pick, use, window, usage, combos, benchmarks, test, doctor, register, remove, and reconcile-slot.
* Added chat channels to the attention lane: Telegram, Discord, and BlueBubbles.
* Added the question ladder: an ask climbs from worker to lead to you. A card carries origin, screenshots, and what was tried.
* Added question sharing across machines on one store.
* Added mail signing with per-machine Ed25519 keys, a DeliveryState vocabulary, a sent view, and withdraw for stuck sends.
* Added the merge queue: green PRs land in batches tested once on main.
* Added CI tiers: open PRs run six at a time by priority. When a slot frees, a held push wakes.
* Added the rules engine: shipped, project, and law sources assemble one rule set, and the doors answer through it.
* Added auto-revert: on a lingering red main, the daemon reverts the culprit merge.
* Added Muse Code as a harness.
* Added the You tab, the reply dock, star pinning, and keyboard scroll mode in the mux.
* Added the web /command page and the /trace page.
* Added codex converge: an old fno@footnote install migrates to fno@fno.
* Added a devcontainer headless spawn that asks the plan and runs in the box.
* Added `fno do pr status main`: main's head verdict across every workflow.

### Changed

* Changed `fno do pr push` to fold main by merge, never by rebase.
* Changed the marketplace name to fno, so the install reads fno@fno.
* Changed plan bodies of open nodes to ride the shared primary.
* Changed the bare spawn, role panes, routed accounts, and account panes to run in the Rust client. The Python spawn seam is deleted.

### Fixed

* Fixed the stop gate reading cancelled CI and a merge freeze as waits, not work.
* Fixed spawn handover claims surviving a name collision and binding the right session.
* Fixed path resolution: one registry resolver for every reader, so spaces resolve the same under env, relative, and nested roots.
* Fixed `fno update` installing an older published build.
* Fixed an unreadable optional-review count holding a merge. It warns instead.

## [0.4.4] - 2026-10-23

236 pull requests since 0.4.3. The mux file viewer renders markdown and shows images through the terminal's image protocol.

### Added

* Added markdown, PDF pages, and png, jpeg, gif, and webp images in the mux file viewer.
* Added node rename: `fno backlog update --to <new-id>` renames a node id in place, and retired ids resolve as aliases.
* Added the by-lane scorecard, and a router that proposes lanes from it.
* Added the fleet view: every machine and its sessions, read from any machine.
* Added intel lenses: the decision lens, the scorecard lens, and the corpus export.
* Added done_probes as a requirement: a code plan with none is refused, not warned.
* Added `--model`, `--effort`, `--permission-mode`, `--route`, and `--account` on the Rust spawn arm.
* Added the take-over door: a superior lead takes over a stalled sub-team.
* Added the merge freeze: a pin only you lift.
* Added the footnote profile over ACP stdio.
* Added claude `--bg` sessions as first-class fleet rows, and every claude launch carrying the Footnote theme.
* Added a session joining fno at its first fno skill.
* Added supersede recording a reason and refusing a narrower successor.
* Added the capacity read: one CPU signal, reserve mode, and the spare classifier.
* Added prompt-wait: a worker parked on a permission prompt reaches its spawner and lead.

### Changed

* Changed roles ls, roles show, and the business-role resolver to answer from Rust.
* Changed mail: the reply, wrapped send, and ordinary mail answer at the tool boundary from Rust.
* Changed pr to the native front door: info, transports, and the wait loop. The Python pr package retires.
* Changed review-hold onto the claim verb, and retract and publish-review onto native verbs.
* Changed the graph store to name the real store in every message and take one lock per spelling.
* Changed every pane harness to spawn on the Rust spine.
* Changed worker rows to carry names, not raw ids.

### Fixed

* Fixed a revive forking a held claude session. A fork stays on the parent row.
* Fixed headless one-shots appearing in the mux without `--mux`.
* Fixed cross-host mail signing the proven session, never a neighbor.
* Fixed the visual gate clearing only on approve.
* Fixed every mux session reader healing a dead server's leftover files.
* Fixed ssh panes reaching file open, obsidian open, and clipboard copy.
* Fixed the machine footprint reading physical footprint by group, not summed RSS.
* Fixed attention false alarms: an empty read closes nothing as lost.

## [0.4.3] - 2026-10-18

32 pull requests since 0.4.2. Adds the `mux.open_with` and `mux.viewer` keys and sharing of one masked pane with a viewer on any network.

### Added

* Added pane share: share the focused pane from the mux and admit a viewer with one key. A pane is watchable over ssh, and the sideline lists who watches.
* Added the `mux.open_with` and `mux.viewer` keys. The file viewer opens as a panel or a modal.
* Added the backlog board as a first-class mux surface, with the org board behind an experimental section.
* Added one secret-masking module for pane text. Outside text never publishes by default.
* Added keep marks on the reaper: `--keep`, `--unkeep`, and `--kept`.
* Added the spawn-gate burst verdict: the gate admits one settled spawn past max_live.
* Added field operators on `fno backlog update`, the freshness batch read, and origin-session backfill.
* Added the demand vote: an outside vote ranks a node and moves nothing.
* Added cross-machine lead succession as one transaction.
* Added the blueprint design step: name routes and unknowns instead of settling the design.
* Added investigate-before-code: target settles the plan's unknowns before the first edit.
* Added `fno backlog calibration`: planned against actual.
* Added `fno agents mail send --raw` in Rust, retiring the Python leaf.
* Added refusal of `pr create` while the bound plan still has an open unknown.

### Fixed

* Fixed review posts anchoring to the real commit, not the head.
* Fixed the merge gate refusing a head whose review never posted.
* Fixed an expired merge-slot lease lapsing while its holder still runs.

## [0.4.2] - 2026-10-17

102 pull requests since 0.4.1. Mux panes re-emit desktop notifications. More commands move to Rust, including claim status and the mail hold commands.

### Added

* Added desktop notifications from mux panes: the wire carries notification shapes, and OSC notices forward to your client. `fno mux notify` sends one from a script.
* Added the setup wizard in Rust: services, projects, verify, dry-run, export, and read-only machine detection.
* Added the spawn gate rules: leads take no slot, and the cap yields to CPU and RAM. A grant lifts it for a window.
* Added the org view: graph, table, and tree modes of the fleet on one pane, opened with prefix+G.
* Added named mux workspaces: a workspace takes its creator's folder, and the sideline header shows each folder.
* Added alt-click link opening in mouse-reporting panes.
* Added native answers for thirteen backlog commands: intake, decompose, batch, pick, discover, requeue, task grain, and epic status. The wheel bodies retire.
* Added the review root in Rust: resolve-level, the finding classifier, and one attestation writer.
* Added the merge verb and pr-watch in Rust: heal, the ledger join, cleanup, and the post-merge ritual.
* Added `--as` for spawn lanes and pi headless one-shots.
* Added the target steps mode, plus `fno do target init` and `fno do target start` in Rust.

### Fixed

* Fixed workspace folders: a named workspace binds its folder, and a new tab never opens in TMPDIR.
* Fixed a click on a live claude row attaching without a plan.
* Fixed memory pressure judging kernel pressure, not swap used.
* Fixed GitHub rate limits reading as a wait, not a failure.
* Fixed `fno mux pane ls` reporting the pane's own cwd.
* Fixed pr-heal capping conflicting refreshes at one per PR per day, and receipting no-op refreshes honestly.

## [0.4.1] - 2026-10-13

616 pull requests since 0.4.0. Two machines can share one backlog. The live cap learns from machine load. The old role names became leads and teams. Agent mail opens with a one-line header.

### Added

* Added the shared store: dispatch claims, the backlog, and cross-host mail run on one libSQL primary. An ssh relay is the fallback.
* Added moving a session to another machine over a pairing code or a file.
* Added the learned spawn cap (AIMD under your ceiling), the machine runaway brake, and the agent-spawn admission gate.
* Added leads and teams as the role words across views, the Rundown page, and check-ins.
* Added the one-line delivered mail header, `fno agents mail show`, `send --subject`, and a JSON receipt on every lane.
* Added the chats store behind the Messages tab: one chat per pair, bubbles, and tap-to-reply.
* Added the notifications bell panel and theme import from files or GitHub.
* Added the backlog note thread: notes append comments, and the boards read the thread.
* Added the backlog search grammar: one parser answers the list, the TUI board, and the web board.
* Added SQL tables for claims and the registry, and one Rust judge for every event, with retention.
* Added the burn watch: on 20 minutes with no edit, the lead gets mail.
* Added the machine runaway brake and the agent-spawn admission gate.
* Added cargo build slots with load-scaled compile slots and opt-in sccache.
* Added the visual-approval gate: a paint PR holds the merge until you look at the shots.
* Added `--until red` on `fno do pr wait`: a red verdict cancels the head's runs and wakes the wait.
* Added duplicate-PR refusal at create, and refusal of net-new tests past the test-delta cap.
* Added draft-PR refusal behind `pr.open_ready`.
* Added updates from CI-built binaries, with a lifecycle journal and `--status`.
* Added the footnote (fnh) and zcode harnesses.
* Added `fno doctor stalls`: one weekly cause table over the event journals.
* Added the composer `!` shell mode, ctrl+b chords, and splits in four directions.
* Added hooks that refuse hand edits of `config.toml`, refuse EnterWorktree from a subagent, and route SendMessage to fno mail.

### Changed

* Changed the state root to one layout. Journals live under history/, logs under logs/, pages under pages/, runtime state under state/, and the graph under db/.
* Changed the backlog verbs (advance, triage, maintain, groom, publish) to answer natively.
* Changed registry rows to mint one fno_id each, addressable at tier 1.

### Fixed

* Fixed a busy server ending a human attach after ten seconds.
* Fixed question holds: a hold blocks once, ends on the second fire, and names the remedy.
* Fixed pr-wait reading a red made only of cancelled checks as pending.
* Fixed merges holding while main's CI is red.

## [0.4.0] - 2026-09-28

1,962 pull requests since 0.3.1. fno runs a fleet of agent workers across several harnesses, with its own terminal multiplexer to watch them.

### Added

* Added the fleet daemon: settle, burn, machine, arms, notify, board, and daily sweep. Fleet revival after a reboot joins it, with the fleet incident breaker.
* Added the lead system: promotion, succession, term limits, the term ledger, and check-in beats. A fleet readout shows every live lead.
* Added harnesses: cursor-agent, grok, kimi, DeepSeek (dsh), and pi, over one capability table with ACP stdio drivers.
* Added the pane keeper: every pane's pty master lives in a keeper that outlives the mux server.
* Added portals: a thread pane becomes an addressable set of seats that persist and restore.
* Added the composer: chips, type-to-filter pickers, an @ node picker, and thread as the default spawn lane.
* Added the backlog store on SQLite: graph.db becomes the only store, with graph.json written on demand.
* Added native claims in graph.db with liveness verdicts, a FIFO wait queue, and task-grain claims.
* Added the event store: one SQLite store beside every durable journal, with judged envelopes and retention.
* Added decisions and law: `fno decide`, the repository law catalog, and operator-only writes.
* Added the attention system: question pages, the mux answer door, and ntfy and webhook sinks.
* Added the operator turn queue: `fno inbox user`, with machine-shaped turns refused.
* Added the intel fold over every session, with `fno doctor intel` and the /fno:intel skill.
* Added `fno do pr heal`: reads a red PR, fixes what it can, pushes once.
* Added `fno doctor footprint` and `fno doctor reclaim`.
* Added the gh budget: one machine-wide GitHub request ledger.
* Added one authorized merge operation with a merge slot for held PRs.
* Added review coverage: the review.posture ladder, diff-pinned attestations, and self-review for code payloads.
* Added territories: one owner per scope and team caps in both spawn gates.
* Added `fno backlog board`, `fno backlog join`, encounter votes, and the demand read.
* Added `fno backlog reopen` and `fno backlog unarchive`.
* Added carveouts: the in-place edit, a severity field, and a close that refuses unharvested rows.
* Added the promise gate: closure refuses a plan that ships less than it promised.
* Added execute waves: ready-task work stealing and task claims through the verb.
* Added blueprint gates: the Consolidation Gate, the Code Index Audit, and surface blocks.
* Added `fno growth-launch` and the four growth-studio roles.
* Added worktree salvage refs and the stranded classifier.
### Changed

* Changed the CLI root to eleven groups: agents, backlog, config, doctor, do, inbox, mail, test, update, whoami, workspace.
* Changed the graph reads and writes to ride the store keeper. Every mutation names itself.
* Changed the Rust mux to own `fno`. The Python console script becomes `fno-py`.
* Changed every spawn to cross one seam with a validated origin and a separate owner.
* Changed the bg substrate name to thread.
* Changed `fno pr status` to the Rust door with a coalescing cache. `fno do pr wait` is now the one sanctioned watcher.
* Changed PR bodies to claim nodes with a Fixes line.

### Fixed

* Fixed feature-worktree builds opening live stores. The fence refuses them.
* Fixed the reaper asking the session, not only the node, before a retire.
* Fixed merge holds reading file overlap, not base distance.
* Fixed stop and rm releasing the stopped session's claims.

## [0.3.1] - 2026-08-04

268 pull requests since 0.3.0. Adds mux workspaces, a stated guarantee model for mail, and accounts that survive a quota limit.

### Added

* Added the mail delivery ladder with a stated guarantee: live injection first and the durable bus as fallback. Receipts say what actually landed.
* Added mail holds on the wall clock: DND with an end time, and a rolling pair budget. Sends queue behind a hold.
* Added managed account slots: a credential registers only after it proves itself, and quota locks carry their reset time.
* Added `fno providers pick` for the account with headroom, and `fno providers doctor`.
* Added mux workspaces and the layout engine: templates, drag to move panes, and seam resize.
* Added the sideline overhaul: density states, the header band, the Backlog section, and tab names that persist.
* Added epics and missions: rollups, contained nodes that never dispatch, and mission drain loops.
* Added done_probes: the loop gates a done promise on the plan's declared probes.
* Added `/target beastmode` for walk-away authority.
* Added the leader-pass skill: one-day delegation that grew into the full orchestrator brief.
* Added the sigma review panel with cite-or-drop evidence and head-pinned attestations.
* Added think receipts: deterministic discovery, sources stamped in frontmatter, and closure classification.
* Added filing-time dedup: similar-node scoring behind the consolidation offer.
* Added claim hardening: machine id on claims, the incarnation fence, and live-tick claim refresh.
* Added `fno pr logs`, the agent-facing CI reader.
* Added the daily groom and the reconcile-findings close for phantom nodes.
* Added worktree overlap detection and the overlaps report.
* Added `fno whoami` answering what model the session actually runs.
* Added the wake ladder that revives an exited session in place.
* Added the three-axis spawn surface: `--harness` is canonical, and spawn takes the prompt.

### Changed

* Changed mux squads to workspaces everywhere.
* Changed the abilities/abi branding to fno across binaries and docs. <!-- fno-rename-keep: historical entry -->
* Changed plan statuses: `shipped` and `archived` retire as values.
* Changed `--provider` to name the model vendor, not the harness.
* Changed `fno pr merge` to close its own node on merge.

### Fixed

* Fixed retired mail aliases migrating and delivering instead of refusing.
* Fixed dir-mutex locks: identify by inode and mtime, and verify before a steal.
* Fixed the ledger writing one cost row per session instead of one per alias.
* Fixed graph deriving node status from the rung table, not plan-path presence.

## [0.3.0] - 2026-07-17

About 417 pull requests since 0.2.1. Republishes the package so the bootstrap install works again. Adds the native terminal multiplexer and the agent worker mesh.

### Added

* Added the mux: panes, tabs, splits, the sideline, leader keys, scrollback search, block capture, and a read-only web bridge.
* Added the agent mesh: `fno agents spawn`, peek, attach, resume, wait, top, and logs, over pane, thread, and headless lanes.
* Added agent mail: the `<fno_mail>` envelope, live injection first, and the durable bus as the fallback.
* Added codex and opencode as spawnable, readable harnesses, and agy panes with its Stop-hook adapter.
* Added the dispatch resolver with per-harness command templates and failover on exhaustion.
* Added provider rotation: managed accounts, quota-aware combos, usage probes, and failover on a quota limit.
* Added parallel lanes with a shared lane cap, and the batch lane that ships one PR per batch.
* Added single-doc plans: folder plans retire, and plan and graph states reconcile both ways.
* Added `fno worktree ensure`, `fno worktree cleanup --merged`, and the per-project isolation policy.
* Added `fno do target start`, bg dispatch, and the boundary-reconcile step.
* Added `fno pr status`, the stale-base guard, the post-merge ritual, and the pr-watch daemon.
* Added `fno scoreboard`: plan fidelity, per-skill and per-provider outcomes.
* Added flat `config.toml` with a one-shot migration from settings.yaml.
* Added epics that close on their last landed child, causal links, and archive read-through.
* Added review peer lanes with the adversarial sub-mode and reviewer attestations.
* Added the keep-going engine: postmortem drain, gate-escape ranking, and retro harvest.
* Added the digest: the while-you-were-gone fold over a node or worktree.
* Added webhook status sinks with per-sink isolation.
* Added the `<watching>` idle: an armed watcher lets a loop wait instead of spinning.
* Added `fno test`, which runs pytest pinned to the worktree.

### Changed

* Changed `fno update` to verify the triad same-build and install the mux front door.
* Changed graph done to mean merged: nodes close on merge evidence.
* Changed the spawn harness default to the invoking harness.

### Fixed

* Fixed the bootstrap republish so a fresh install works again.
* Fixed batch state rooting at the canonical repo, so the batch lane works across worktrees.

## [0.2.1] - 2026-06-24

### Fixed

* Fixed fno creating a `.fno` folder in projects that do not use fno.

## [0.2.0] - 2026-06-24

Adds the backlog dispatcher, cross-project spawn and per-spawn model routing.

### Added

* Added cross-project spawn: `-P/--project` dispatches work to another project, and a session works only in its own project.
* Added role-based model routing per spawn, with the z.ai lane and its config-driven endpoint.
* Added the active-backlog drain: a resident supervisor with wake scheduling, nudges, and a circuit breaker.
* Added `fno research`, the scout executor, and a guard against SSRF on self-fetch.
* Added the `/ship` umbrella: PR and doc deliverables under one verb.
* Added `fno setup wizard`, `fno setup cli-hooks`, and the first-run nudge toward setup.
* Added multi-key atomic `fno config set a.b=1 c.d=2`, `fno config unset`, and block values from JSON or YAML.
* Added born-with-why: filing a node offers a grounded `/think` pass.
* Added tournament triage: pairwise Copeland ordering for the backlog.
* Added node provenance: parent edges stamped at birth and read back by `fno backlog provenance`.
* Added the structured, fail-closed return contract for subagent results.
* Added the Homebrew formula and the Intel-Mac install path.

### Fixed

* Fixed setup exiting cleanly on Ctrl-C and recovering a stale partial skills clone.
* Fixed `fno config` validating a multi-key batch against the final block state.

## [0.1.0] - 2026-06-18

The first release. The fno CLI, the backlog graph, the target pipeline skills, and the Claude Code plugin.
