# Mods and layouts

A mod is a panel a user adds to the fno mux. A layout is a whole-window arrangement whose slots name mods. Both are components of a function pack, so they install, verify and list through the one plugin host, `fno config plugin` ([function-pack-substrate](function-pack-substrate.md)). There is no second registry.

## The manifest

A pack declares mods and layouts in its `plugin.yaml` beside any other component. A pack of only mods is a valid pack.

```yaml
id: my-panels
version: 0.1.0
footnote_compat: {minimum: "0.0.16"}
mods:
  - id: verdicts
    title: Review verdicts
    summary: The newest review verdict on each branch.
    preview: mods/verdicts/preview.png
    recipe: mods/verdicts/RECIPE.md
    place: split            # split (default), popup or sideline
    feed:
      argv: [fno-agent, review-summary, --ledger]
      rows: ""              # JSON pointer to the row array; empty when the output is the array
      columns:
        - {key: /branch, title: branch}
        - {key: /verdict, title: verdict}
layouts:
  - id: review-desk
    title: Review desk
    summary: The calling pane on the left, open PRs on the right.
    preview: layouts/review-desk.png
    recipe: layouts/review-desk.md
    tree: {split: {axis: Horizontal, children: [{weight: 2, tree: {slot: main}}, {weight: 1, tree: {slot: side}}]}}
    slots:
      - {name: main, binding: anchor}
      - {name: side, binding: {mod: verdicts}}
```

A mod declares exactly one render path:

| Path | What runs | Starts |
|---|---|---|
| `feed` | One fno read from a fixed list. `fno config plugin open` draws its JSON rows as a table. No pack program runs. | on |
| `run` | The pack's own argv, from the pack directory. | off, until switched on |
| `native` | Nothing. It names a view the mux paints itself, such as `backlog-board`. | on, and stays on |
| `view` | Nothing. A pack-relative JSON file of blocks; its live blocks read through the host's reader. | on |

Verify checks each mod and layout. The id is one safe path component, and the mod has one render path. A feed starts with a listed read, such as `fno backlog board` or `fno agent internal pr review-summary`, and carries no `--output` or `--fix` flag. The list is `FEED_READS` in `crates/fno-proto/src/pack.rs`. A feed starts on, so it must not write state on every redraw. A command outside the list belongs in a `run` mod, which starts off. Mod and layout ids share one id space, because a switch is keyed by id. The `preview` is a PNG under 2 MiB and 4096 pixels a side. The `recipe` exists. Both files sit inside the pack directory. A layout binds exactly one `anchor` slot, every tree leaf names a slot, and every `mod` binding names a mod of the same pack.

A pack that declares no mods or layouts keeps the digest it had before these fields existed.

## Commands

| Command | Does |
|---|---|
| `fno config plugin verify <dir> --json` | Verify; the JSON carries `mods` and `layouts` arrays. |
| `fno config plugin activate <dir>` | Install a local pack. |
| `fno config plugin install <git-url>` | Install a mods-and-layouts pack from a URL, behind consent. |
| `fno config plugin enable\|disable <pack>[/<id>]` | Switch one component, or every component of a pack. |
| `fno config plugin ls --json` | Each pack with its `mods`, `layouts` (preview and recipe as absolute paths, `enabled`, `runs_code`, `kind`, and, per layout, `tree` and `slots`) and `source`. A top-level `shipped` array names a pack this Mac has not installed yet: its `dir`, and its own `mods`/`layouts` rows, every one `enabled: false`. |
| `fno config plugin open <pack>/<mod>` | Show one mod in this terminal. |
| `fno config plugin gallery [--json]` | Published packs from GitHub topics. Installs nothing. |

The mux settings modal has a Mods tab. It reads the same `ls --json` feed as the GPUI app, so both show one list. Each mod row carries its switch, its preview and recipe (they open in the file viewer), and an `open in a pane` row. `install from URL` runs the install in a new pane, so the consent card and its prompt reach a real terminal. `browse published packs` opens the gallery in a pane too, so a slow network read never holds the mux.

The desktop app has the same list as its Mods view (cmd-3). Both hosts parse the feed with one module, `crates/fno/src/ui/plugins_feed.rs`. The view draws `preview.png` as an image and renders `RECIPE.md` in place. Install and open run in a mux pane on the attached session, so the consent prompt stays the CLI's. The app also shows the project switch beside the machine switch. Its controls are in [The desktop app](../desktop-app.md#the-window).

## The project switch

A project can carry its own answer to "is this on here": a `[mods.switches]` table in the project's `.fno/config.toml`. Keys are `PACK/COMPONENT`, values are booleans. The registry stays the only machine switch. The project file only asks, per project.

One rule, `profile::decide` in `crates/fno-agent/src/spawn/plugins/profile.rs`, answers every on-here question. Its inputs are the machine switch, the project's entry (or none) and whether the component runs code.

| Machine | Project | Runs code | On? | Decided by |
|---|---|---|---|---|
| any | not named | any | machine switch | `machine` |
| any | off | any | off | `project` |
| any | on | no | on | `project` |
| on | on | yes | on | `this_mac` |
| off | on | yes | off | `project_request` |

The table is read from the checkout root above the focused folder, the same file `config set --local` writes. A linked worktree reads its own `.fno/config.toml`, never the main checkout's. A project rooted at the home folder has no project file, because that file is the machine's own. A built-in mod stays on whatever a project says, and the entry is named in a note.

The last row is the security rule: a project file never turns on a mod that runs code while this Mac keeps it off. The reader enforces it. The desktop app never offers the button that writes such an ask. `decide` takes no registry and no manifest, so the rows above are the whole rule.

Writes go through the config doors, one entry at a time:

```bash
fno config set --local 'mods.switches.demo/clock' false
fno config set --local 'mods.switches.demo/clock' true
fno config unset --local 'mods.switches.demo/clock'   # the machine switch decides again
```

The doors split config keys on `.`. A target that itself holds a dot is refused like any unknown key. Edit that entry by hand. `fno config plugin enable|disable --project` is refused the same way, naming the `set --local` form.

`fno config plugin ls --json` carries the answer: each mod row gains `enabled_machine`, `decided_by` and `project_file`, and the envelope gains `notes`. A note names every ignored thing. Examples are an unparsable project file and an entry that is not a boolean. A `mods.switches` value that is not a table is named too. So is a `[mods.switches]` table in the global config, which has no meaning. When anything is ignored, machine switches apply.

`fno config plugin open` re-checks the same project at launch and names the deciding file in its refusal. A layout graft asks the anchor pane's project before it builds: a mod off there fills its slot with a shell.

`.fno` is typically not tracked. A profile travels to another machine only when the project tracks its `.fno/config.toml`; until then it switches on the machine holding the file alone.

## The trust boundary

A URL install runs third-party content, so no step before consent lets that content run.

1. Stage. A shallow clone with `core.hooksPath=/dev/null` and no submodules, into `<role root>/.packs/.staging-*`. No repo hook, submodule or script runs.
2. Measure. The manifest parses and verify passes on the staged tree. A sha256 covers every file: path and bytes, sorted, `.git` left out. A symlink refuses. Roles, skills, agents, adapters, workflows and evaluators reach agents. A URL pack that declares one refuses, so those install from a local path only.
3. Show. The consent card prints the URL, the commit and the content digest. It names every argv a mod runs or reads and every declared effect. It ends with "not reviewed by fno".
4. Consent. An attended terminal answers yes. Otherwise install files a `local.plugin-install` effect request bound to the content digest. It prints `fno inbox approvals decide <digest> --as <principal> --approve` and exits 2. A principal that config names for that class approves it, and the next install of the same commit proceeds. An agent can stage. Only the operator consents.
5. Commit. A URL pack never replaces a pack id installed from a local path or another URL. The tree moves to `<role root>/.packs/<pack>/`. The registry records the URL, the commit, the digest, the consenting principal and the time. Before `open` runs a command mod, it hashes the pack again and refuses on any change. A new commit is a new digest, so a new consent. Nothing updates on its own.

## Publish a pack

1. Put `plugin.yaml`, a `preview.png` per component and a `RECIPE.md` per component in a public git repo. The recipe says what the panel shows and every command it runs.
2. Tag the repo with the topic for what it carries: `fno-mod`, `fno-layout` or `fno-pack`.
3. Check it: `fno config plugin verify <repo dir> --json` exits 0.

The text an author can paste into an agent: "Install the fno pack at `<git URL>`: run `fno config plugin install <git URL>`, show me the consent card, and wait for my approval."

## A layout slot that holds a mod

A graft spec binds a slot to a mod with `binding = { mod = "<pack>/<mod>" }`. The graft flag form is `--slot mod:<pack>/<mod>`. For example: `fno mux layout graft --at current --template <t> --slot mod:fno-panels/review-ledger`.

The spec carries a target and no command. The server runs one fixed argv for it: `fno config plugin open <pack>/<mod>`. No spec can name another command. A target that is not `<pack>/<mod>` refuses before any pane starts.

The server reads the switches with `fno config plugin -J ls` before it builds the layout. An enabled mod gets a pane, and its receipt reads outcome `mod`. A switched-off mod fills its slot with a shell. The receipt reads outcome `shell` with reason `mod off`. A mod that is not installed, or a read that fails, also fills a shell, and the reason says which. No other slot changes. The `open` command checks the switch and the digest again at launch.

A mux restart does not reopen a mod pane. A mod pane returns only when its keeper re-adopts it. A lost keeper leaves a shell. Whole-window `layout apply` has no mod slot yet.

### Apply a layout by name

A pack's own layout grafts by `<pack>/<id>` alone: `fno mux layout graft --at <pane> --layout fno-panels/review-desk`. `--layout` cannot combine with `--template`, `--slot` or `--spec`. The command reads the layout's `tree` and `slots` fresh from `ls --json`. It binds each `Binding::Mod` slot to `<pack>/<mod>` on the wire. That is the same target a hand-built `--slot mod:` graft names. A layout that is off refuses with the command that turns it on. An unknown `pack/id` refuses by name. No code runs to resolve it: the read is the same `ls --json` every host already trusts.

On the Mods page, a layout row that is on shows two buttons. "Add beside this pane" grafts at the focused pane. "Open in a new tab" makes a fresh tab first with `fno mux tab create --json`, and grafts at its pane. If the graft is refused, that tab closes again. Both run the same `--layout` command the CLI does, off the UI thread, and the app shows the terminal on success.

A fresh Mac has no packs. The Mods page still lists the plugin's own shipped packs under Available. That list is `ls --json`'s `shipped` array, read from the plugin tree `plugin_install.rs` builds. It only names a pack whose manifest declares a mod or a layout. It reaches no agent: no skill, role, workflow, or bundled subagent. It runs no code. A row there is one press away from on. It runs `fno config plugin activate <dir>`, the same door a local-path pack always installs through. The page reads the list again once that lands.

Native mods list and preview, and their views open from the mux as before.

## Hosted users

A hosted user is an invitee on the owner's web bridge. The bridge runs `fno mux serve --web` behind `tailscale serve`, and a `[[web.invites]]` row in the owner's [trusted file](attention-items.md#the-trusted-file) names the login. A mod, a layout or the served folder cannot add that row. A revoke stops the next view read and the next look write, with no restart. The owner at their own machine is the login `local`. A bridge with no invite list knows no login, so it shows no personal views and refuses a look change.

A hosted user's views are personal. They are not packs, and nothing installs them. Each one is a `view` document in the store, kept per login and per project:

`<state root>/mux/web-mine/<login key>/<project>.json`

The login key is the first 16 hex digits of the SHA-256 of the lowercased login, so no email lands in a path. A file holds `look`, `views` and `history`. Each write moves the prior look and views onto `history`, and the file keeps the newest three. A file that does not parse draws no views. The page names the parse error, and a look write answers 409 and leaves the file as it is. The owner writes the file by hand for now.

`/hq` draws the caller's views in a Mine section, from `GET /hq/mine.json`. A login with no views sees no section. On the bridge, a live block never starts a process. `crates/fno/src/serve/web_mine.rs::hosted_read` answers a closed table from the rows the bridge already holds:

| Live argv | Answers |
|---|---|
| `fno backlog get <id>` or `fno backlog get <id> --json` | The graph row as one object, when its `project` is the file's project and the caller's invite covers it |
| `fno backlog list` or `fno backlog list --json` | `{rows, total, showing, hidden}` over the rows of that project the caller's invite covers |

An invite whose scope is `*`, the node, or an ancestor of the node covers that node. Any other argv, an extra flag, or a node outside the invite answers nothing. The block then keeps its declared rows, and the page names the refused read. A hosted row is the raw graph row: the computed keys of the CLI `get` (`_number`, `_reading`, `_resolved_cwd`, `children`) are absent. A local feed keeps its own reader, which runs the read as a process.

`POST /hq/mine/look` with `{"project", "look"}` stores the look. A look is a pick from closed sets. `theme` is auto, light or dark. `density` is comfortable or compact. `accent` is ink, blue, green or violet from the house tokens. A value outside the set, or an unknown field, answers 400. Raw CSS is not a choice, because a `url()` in CSS can send data off the page. The accent tints the Mine frame only, since hue carries state everywhere else. The page applies the look of the first project file, and a change posts to that file.

What a hosted user can change, and what never changes:

| Surface | A hosted user can change it | How |
|---|---|---|
| Look | yes | Theme, density and accent from the closed sets above. |
| Panels | yes | Views in their own Mine section. |
| Layout | not yet | Order and hiding of the page's sections, for that login. |
| Page defaults | not yet | Default filter, sort and the node the page opens on, inside the invite scope. |
| Skills and rules | no | They change what agents do on the owner's account for everyone in the project. |
| Gates | never | Review, merge, CI, loop-check, effect approvals. A view is data, and no gate reads it. |
| Auth | never | Invites, roles, scope, bind, token. The invite gate runs before any view is read. |
| Billing and accounts | never | Accounts, routes, models, budgets. |
| Other users' state | never | Another login's views, and nodes outside the caller's invite. |
| Telemetry consent | never | Only `fno doctor telemetry on` at a terminal writes it. |
