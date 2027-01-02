# Org view

Press prefix+H to open the org view (prefix+G still works for one release), and press it again to return to the agents list. Prefix+V still cycles Agents, Backlog and Org. The view is HQ. It shows every machine on the fleet map, the leads on each machine and the live sessions that report to them.

## Shape

The explorer fills the left 34 columns. It lists the fleet, then each machine, then the leads on each machine. A lead is the seat a session reports to, such as the mux lead or the fleet lead. The open lead lists its seats, one per live session, with a status glyph: `⊘` blocked, `●` writing, `◐` parked, `○` quiet and `◌` unknown. Feed and System close the list.

The right pane follows the selection. On the fleet, a machine or a lead it shows one of five tabs over that scope:

- Table: one row per seat, grouped by lead, with its runtime, model, state, age, use and last turn. The use column carries the session's priced cost, and the totals line sums the scope's published use.
- Recent: the seats with a published last turn, newest first.
- Overview: the machines with their beat age, the scope's shape and state counts, then its leads or seats.
- Graph: one column per lead, one box per seat with its name and model. A lead over six seats wraps into a `↳` column.
- Health: each machine's verdict, then three signals: no status, parked over two hours, and silent over two hours.

A seat shows its page instead: context, current activity, token use, the node it works, its last turn and its seat facts. The facts include its lead and project. Feed lists the open questions to the user. System lists each machine's state, beat, cap, memory and CPU.

Below 80 columns the explorer paints alone, and the bottom bar names `F` for full screen.

## Look

The view wears the panel slots every fno view wears: body text, bold for emphasis and the dim slot for meta. It paints no accent color and no all-caps word. Headers such as Explorer, Feed, System and Current work are bold sentence case. The right pane's title names the selection: Fleet, a machine such as u, a lead or a seat. Tabs, column heads and entries use sentence case too.

## Keys

Use `j` and `k` or the arrows to move in the explorer. The cursor opens each lead it reaches. Use `h` and `l` to change tab, or `1` to `5` to pick one. Press `u` or Backspace to go up from a seat to its lead, its machine and the fleet. PageUp and PageDown scroll the right pane. `F` toggles full screen, `?` shows the keys and Esc returns to Agents. `W` opens the web bridge's `/command` page in the browser. With no live bridge, the notice names the `fno mux serve --web` command to start one. Over ssh, a bridge bound to loopback opens nothing, and the notice names `--bind 0.0.0.0`. The tab persists across client restarts.

Enter on the fleet, a machine or a lead moves to the next row, so Enter on a lead opens its first seat. Enter on a seat attaches it. Space peeks, `x` stops and `P` opens the portal picker. A tap selects a row, a tab or a graph box. A second tap on the selected seat acts like Enter.

The bottom bar is the key bar. It leads with the keys that act on the selection, in body text. The breadcrumb (`fleet → u → rowan → scout`) and the read state follow in the dim slot.

## Reads

The view reads `fno-agent top --machines --json` and the backlog model off the UI loop. One read runs at a time, every 60 seconds, with a 30-second bound. The fleet map comes from the shared primary, so the other machine's seats show beside this one's. With no `store.remote_url`, fleet top answers this machine alone, and the bottom bar shows its notice.

A failed read keeps the last good fleet. The bottom bar names the failure and its age. If the primary fails after a good read, the last good fleet stays too. If the first read fails, the right pane names the failure.

Each fleet session carries `parent`, its spawner's session id prefix. A seat with a role is its own lead. Any other seat walks its spawner chain to the first seat with a role, and that seat is its lead. A seat sits on its own machine under that lead's name, so a lead on another machine still names the group. A chain that reaches no seat with a role, or runs past eight steps, puts the seat under `no lead`. A pane with no harness, or a shell, is not a seat. Within a lead, seats with a role list first, then writing, parked, quiet and unknown seats.

## Loading

A view that is still reading says so, and it moves. The mux Messages tab and the backlog board paint a spin frame and the seconds the read has run (`reading threads · 12s of 30`). Skeleton rows pulse on the shared breathe. On the web bridge, the nav carries a bar that sweeps while a read runs and turns red on a failure. The HQ header ticks the seconds, and its panels hold skeleton rows until their rows land. A failed HQ read keeps every panel that landed and offers retry. Code: `reading_line` in `crates/fno/src/ui/lattice.rs` and `LOADER` in `crates/fno/src/serve/web_timing.rs`.

Each first read is bounded at its source. `fno agent internal mail threads` opens only the chat files written inside its 7-day window and parses each line once. The answer's `older` block counts the chats it left unread. The Messages list names them at its end, and `j` past the last row widens every later read to the block's `next_since`. That step reaches back at least to the newest unread chat, so a quiet month never ends the list. The web backlog list answers 200 rows, sorted on the bridge before the cut, and asks the next 200 as the page nears its end. HQ decisions answer 100 rows a page, filtered on the bridge.

A read never waits on a slow source the page already has. When held backlog rows are over 30 s old or the store moved, the bridge serves them and gathers once behind them. The answer reads `refreshing`. The page then moves its bar and asks again in 1.5 s. Only the read after the viewer's own `/backlog/act` gathers first, so the edit shows. HQ's asks read lands on its own, one at a time: the Thoughts panel holds its skeleton until it does. Code: `model_plan` and `refresh_hq` in `crates/fno/src/serve/web.rs`.

`/hq/model.json` and `/backlog/model.json` carry a `Server-Timing` header that names each step and its milliseconds (`gather`, `fleet`, `questions`, `mine`). `fno agent internal mail threads --format json --timings` prints one `mail-threads timing <stage> <ms>` stderr line per stage. `bash scripts/ops/web-load-probe.sh` times each first read against its bound and exits 1 past any of them.

## Local and remote seats

A seat joins this mux's registry row only by its full harness session id. A short id or a name never joins. Only a joined seat takes Enter, space, `x` or `P`. A seat on another machine shows `fno agent session attach <short> on <host>` and no action keys. An unjoined seat on this machine shows the same command and says no pane here carries the session.

## Gaps show their basis

A field with no reading names its basis, never a blank. A machine on an old daemon publishes no seat facts, so its seats read `not published` for model, start, last turn and cwd. Health reads `not sampled` while no machine in scope has a fresh verdict, and never a healthy word.

The fleet map publishes no message text. Recent, Table and the seat page show `not published` and the last turn's age in place of the text.

## Snapshots

`fno mux serve --snapshot --view <view>` shoots eight views: `org-table`, `org-recent`, `org-overview`, `org-graph`, `org-health`, `org-seat`, `org-feed` and `org-system`. A fleet map with no seat refuses the shot. `scripts/ops/mux-demo-snapshot.sh` seeds an invented two-machine fleet map for them.
