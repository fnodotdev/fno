# Install fno

## Is this page for you?

You decided to try fno. This page installs it on your harness, proves the install worked, and sets up your first project. When `fno --version` prints a version and `/fno:` autocompletes, go to the [quickstart](quickstart.md).

Not for: a first PR. That is the [quickstart](quickstart.md).

## Install

### Claude Code

In any Claude Code session:

```
/plugin marketplace add fnodotdev/fno
/plugin install fno@fno
```

The catalog pins the fno entry to a folder inside the release tag, not the whole repository. It holds no git history and no Rust source, only the skills and hooks a session actually loads. The release job moves that pin. Turn on auto-update so releases reach you: in `/plugin`, open **Marketplaces**, select **fno**, and choose **Enable auto-update** (it is off by default). Without it, run `/plugin marketplace update fno` after a release.

The add clones the repository, so a slow connection can hit the 120-second "Add marketplace" timeout. Retrying usually lands it.

The add can refuse with `Cannot add marketplace "fno": its source doesn't match its extraKnownMarketplaces entry`. That means an older dev install registered your local stage under the name `fno`. Run `fno update` or `fno config plugin install claude` once. Each moves the stage to its own name, `fno-dev`. Then the add works.

The previous stage path, `~/.fno/plugin-stage`, remains readable during migration. `fno update` rebuilds the new stage, repoints configured harnesses, and keeps the old stage until earlier sessions exit and no config names that old path.

`fno config plugin install claude` is the dev channel: it installs your local checkout for development. It registers the stage at `~/.fno/install/plugin-stage/fno` as the marketplace `fno-dev`, and installs `fno@fno-dev`. The public `fno` name stays free for the GitHub catalog, so both installs can sit side by side. Only one copy loads. If `fno@fno` is installed, the dev install turns it off. Its receipt names the command that turns it back on. For Codex, both channels share the one id `fno@fno`, so a Codex dev install refuses with exit 3 over a release install. Pass `--dev` to switch.

An install made before the marketplace rename reads `fno@footnote`. It keeps working, and `fno doctor` reads it and names the move. To move a GitHub install to `fno@fno`, run `/plugin uninstall fno@footnote` and `/plugin marketplace remove footnote`, then the two commands above. The dev install, `fno config plugin install claude`, moves a local `footnote` stage by itself. For Codex, `fno config setup run --only harness-wiring` moves a release install and `fno config plugin install codex` moves a dev install.

On the first session after install, footnote prints the install plan and starts nothing: a person's yes is what runs it. Install the plugin mid-session and the same notice arrives on the session's next prompt. On a yes, run `bash <plugin root>/.claude-plugin/postinstall.sh`. Its output ends with `installer exit 0` on success. The installer edits no shell profile. The installing session can use `fno` right away: call it as `~/.local/bin/fno`. When your PATH already carries `~/.local/bin`, bare `fno` works too. No new session is needed. The `curl -fsSL https://fno.sh | sh` route is the one route that edits a shell profile. There, new terminals get bare `fno`. When your PATH lacked `~/.local/bin`, the current shell needs the export the installer output prints.

### Codex, opencode, agy and other harnesses

Codex CLI:

```
codex plugin marketplace add fnodotdev/fno --sparse .agents/plugins
codex plugin add fno@fno
```

This route follows `main`: Codex syncs the marketplace each time its daemon starts, and each new version needs your approval again. With the fno CLI installed, run `fno config plugin install codex --release` instead. It pins the plugin to your installed release, and `fno update` moves it.

When fno's own setup installs the plugin, it also approves fno's own hooks in Codex, so Codex does not ask you to review them. Your own hooks are untouched. To see the approvals, read the `trusted_hash` entries under `[hooks.state]` in `~/.codex/config.toml`.

The `--sparse .agents/plugins` flag matters. Without it Codex clones the whole repository as its catalog, instead of the one folder the catalog entry names. Codex asks for your approval again whenever a new fno version changes a hook's contents. Approve the version you expect. Never approve a version you did not expect to change.

Antigravity (`agy`): run `bash scripts/install/agy-plugin.sh` from a clone. It installs a staged payload and checks that `agy plugin list` names Footnote. For a slow install, set `AGY_PLUGIN_INSTALL_TIMEOUT_S=120`.

Every other harness has its own page under [harnesses/](harnesses/). [HARNESSES.md](HARNESSES.md) says what works on each one.

### What fno reads from your own conversations

fno does not learn from the agent conversations it did not start, unless you turn that on. To turn it on, run `fno config set user.learn_from_conversations true` in your own terminal. An agent cannot do it for you. A second setting, `user.save_conversations`, keeps a readable copy of each Claude Code or pi session. It is off by default too. [PRIVACY.md](../PRIVACY.md) lists what fno reads and keeps with each setting on and off, and how to delete it.

### The CLI alone

`curl -fsSL https://fno.sh | sh` installs the release tarball into `~/.fno/install/bin`. The tarball holds one program, `fno`, and the link `fno-agent` that starts it as the agent client. The tarball does not carry `fno-app`. The desktop app ships only on its own `fno-app-v*` release line (`release-app.yml`). On a real terminal of a machine fno has not set up, the install stops after the binaries and prints `next: run fno`. The first bare `fno` opens the setup wizard. Its first screen lists the agent CLIs on PATH, and Enter wires them all with the recommended settings. The second choice walks through setup and wires the CLIs at its end. Ctrl-X skips the questions, still wires the CLIs, and marks the wizard done. Ctrl-C cancels it, and the next bare `fno` offers the wizard again. An agent install (`sh -s -- --yes`, or `FNO_YES`/`FNO_NO_WIRE` set) and CI keep the non-interactive setup. A wizard that already finished or was skipped never runs twice. Its marker at `~/.fno/db/sidecar/wizard-done` proves it. The first bare `fno` after a Homebrew or `--yes` install is where a person answers the questions. After that, bare `fno` opens the mux straight away. On macOS, `brew install fnodotdev/fno/fno` installs the same tarball. The formula refuses Linux. The PyPI wheel (`uv tool install fno` or `pip install fno`) is a bridge for old installs. It is frozen at 0.4.8: PyPI no longer takes new releases. An update moves the wheel install to the tarball install. The crates `fno` and `fno-agent` are on crates.io, so `cargo install fno fno-agent` installs them. Never repair a dev or cargo install with the wheel. `uv tool install fno` installs the frozen 0.4.8 binary again. Use `fno update`, or rebuild with `cargo install fno fno-agent`. To build from source instead, clone the repo and run `cargo install --path crates/fno` and `cargo install --path crates/fno-agent`. They put the front door and the `fno-agent` client into the cargo bin dir with your Rust toolchain.

### Local clone

Clone, run setup, get the CLI:

```bash
git clone https://github.com/fnodotdev/fno.git
cd fno
bash scripts/setup.sh
```

The setup checks the prerequisites (`bash`, `git`, `gh` and `jq`). It registers the global `~/.fno` state dir and scaffolds `.fno/config.toml` in the clone. When no `fno` answers, it installs the CLI through the same `fno.sh` the curl one-liner uses. Afterwards `fno`, `fno-agent`, and the mux all answer. Per-path overrides live in the `config.paths.*` keys: see [path configuration](path-config.md).

### Windows (WSL2)

fno runs under [WSL2](https://learn.microsoft.com/windows/wsl/install), not native Windows. The loop leans on POSIX file locking, Unix sockets, and signals that Windows handles differently. WSL2 is real Linux, so everything here works unchanged inside it.

One-time setup, from PowerShell as Administrator:

```powershell
wsl --install        # installs WSL2 + Ubuntu; reboot if prompted
```

Then open the Ubuntu shell and work from there. Install `gh` and `jq`. Run Claude Code inside WSL2, and follow the install steps above. Keep your repos on the Linux filesystem (under `~/`), not `/mnt/c/...`. On the Windows mount, file locking and file watches are slow and unreliable.

## Try a release candidate

A candidate (`0.0.26rc2`, say) carries its own hooks and skills. Install it with `curl -fsSL https://fno.sh | FNO_VERSION=0.0.26rc2 sh`, then run `fno config setup auto-wire`.

In Claude Code the candidate installs as `fno@fno-rc`, from a catalog of its own, and `fno@fno` turns off. Its plugin options and data are its own, and a move to a newer candidate resets them. The public `fno` marketplace is not touched, so `claude plugin marketplace add fnodotdev/fno` keeps working. Running the public commands on a candidate turns both plugins on: `fno doctor` names it, and `fno config setup auto-wire` fixes it. To go back, run `fno update` to the next stable release. To go back to `0.0.25` or older, that program does not know the candidate plugin and leaves it on. Run `curl -fsSL https://fno.sh | FNO_VERSION=0.0.25 sh`, then `claude plugin marketplace remove fno-rc`, then `claude plugin enable fno@fno`. On a machine that never had `fno@fno`, run `claude plugin marketplace add fnodotdev/fno` and `claude plugin install fno@fno` instead of the last command.

In Codex the plugin keeps the id `fno@fno` and is pinned to the candidate's tag.

## Verify it worked

```bash
fno --version          # prints a version
```

If `fno` is "command not found", your install predates the complete payload or is a source/editable dev build (those are development artifacts and carry no binaries). Every supported channel ships the Rust **`fno` front door**: the plugin's first-session installer, `fno.sh`, and Homebrew. Repair: run `curl -fsSL https://fno.sh | sh`, or build the front door from a clone with `cargo install --path crates/fno` (needs a **Rust toolchain**, `rustup`). When the front door is missing, a Claude Code session also reminds you. To see what is missing, run the zero-binary doctor from the installed plugin tree: `bash ~/.claude/plugins/cache/footnote/fno/*/scripts/install/bootstrap.sh`. It prints every prerequisite's state and exact fix as JSON. `--repair` runs the plugin's own installer and never edits shell rc files. `--from-source <checkout>` builds and installs from a clone.

Inside Claude Code, type `/fno:` and skill autocomplete appears (`target`, `think`, `blueprint`, ...).

```bash
claude /status         # shows your Claude account; if not, run: claude login
gh auth status         # authenticated; if not, run: gh auth login
```

`gh auth status` is the most common cold-start failure. Credentials for each provider are in [the auth guide](auth.md).

## Configure your project

Configuration lives in `.fno/config.toml` (project-local) layered over `~/.fno/config.toml` (global). The global file holds shared defaults. The project file holds only the per-repo deltas. There are two ways to set it up.

**In a Claude Code session (agent-driven):**

```
/fno:setup
```

**In the terminal, no agent (CLI-native):**

```bash
fno config setup run --yes         # takes every recommended default, never prompts, prints the JSON report
fno config setup run --check       # names each missing piece (agent CLI, gh login, jq, git, fno-agent) and config drift, each with its fix
fno config setup run --list --json # the step table (global, project, contributor layers)
fno config setup plan --advanced   # the advanced config tier, as JSON
```

Both walk the same schema-derived question plan and write through the validated config writer. A typo or an out-of-range value is rejected, not silently stored.

To wire fno's SessionStart context into Codex and Gemini user config, run `fno config setup cli-hooks`. The wizard does not do this step.

### Reading and editing config directly

```bash
fno config get config.review.github_apps            # read one value
fno config set config.auto_merge.enabled true       # set one key (atomic, schema-checked)
fno config set a.b=1 c.d=2                           # set several keys in one atomic call
fno config unset config.auto_merge.enabled          # remove a key (reverts to its default)
fno config doctor                                    # what resolved, and any suspicious values
```

`fno config set` also takes a whole block as JSON: `fno config set config.review '{"github_apps":["chatgpt-codex-connector"]}'`.

### The settings to touch first

These are real keys in `config.toml`. Run `fno config get <key>` to read any of them, or `fno doctor schema --markdown` for the complete reference:

| Key | What it does | Default |
|-----|--------------|---------|
| `config.review.github_apps` | External review bots that must approve before `target` calls a PR done; none set means no external gate | none |
| `config.review.posture` | How much review a code PR needs before it can merge; unset floors at `self_review` (nine-rung ladder) | none |
| `config.review.max_rounds` | Review rounds per PR, counted across its whole life | `2` |
| `config.review.external_reviewers` | Which reviewer(s) `pr check` waits on (e.g. `gemini`, `codex`) | `[]` |
| `config.auto_merge.enabled` | Let `target` merge a PR itself once review passes | `false` |
| `config.target.defaults.max_iterations` | How many times `target` retries before stopping | `40` |
| `config.backlog.id_prefix` | The prefix for minted backlog node ids (e.g. `fno-a3f9`); unset defaults to `x` | `x` |
| `config.obsidian.enabled` + `.vault` | Store plans and design docs in an Obsidian vault | `false` |
| `config.project.vision` | One line: what this codebase is and why (project-scoped) | none |

Budget and skip behavior are not config keys. They are flags you pass to a run, for example `/fno:target --budget 25 "..."` or `/fno:target --no-external "..."`. See [the target guide](guides/target.md) for the full flag list.

## Set up a second machine

A second machine does not re-answer every question. Export the setup from a machine that already works, copy the profile over, and join it on the new one.

On the set-up machine:

```bash
fno config setup run --export --out fno-profile.toml
```

On the new machine, pick the join that fits who is present:

| Who runs it | Command |
|---|---|
| A person, in a terminal | `fno do wizard --join fno-profile.toml` |
| A person, in a session | `/fno:setup join fno-profile.toml` |
| A script, no person | `fno config setup run --yes --only join --join fno-profile.toml` |

The join prints the diff first, then applies. The previous global config is backed up to `~/.fno/db/sidecar/setup-backup/`. Later, `fno config setup run --check --json` shows how the machine has drifted, each row with its fix.

What travels is decided per key, once, by `classify` in `crates/fno/src/setup/setup_profile.rs`:

| Class | Decided by | On a join |
|---|---|---|
| Secret | the leaf name carries `token`, `secret` or `password`, or ends `api_key` | never exported |
| Local | machine paths and names: the `paths.`, `work.`, `user.`, `build.`, `accounts.`, `agents.provider_limits.`, `store.` families; the exact keys `state_dir`, `plans_dir`, `obsidian.vault`, `research.output_dir`, `lead.enabled`, `agents.max_live`, `agents.max_live_per_territory`; or any string value starting `/` or `~` | stays behind, listed in the diff |
| Portable | everything else | travels |

The machine-local rows still need answering here. The wizard handles the big one: tick its projects screen and it appends this checkout to `work.workspaces.main.projects` through the validated writer.

When a person runs the wizard, a preset sets the pace. The preset screen opens with `balanced` highlighted. `--preset aggressive|balanced|user-reviewed` pre-answers it.

| Preset | Decides | Harnesses | Models | Services | Auto-merge |
|---|---|---|---|---|---|
| aggressive | everything with safe answers | every detected one | the first catalog lane per harness | all three | on after review and CI |
| balanced | the safe middle | the detected ones with credentials | each harness keeps its current model | the PR watcher and the groom | off |
| user-reviewed | nothing without you | none ticked | each harness keeps its current model | none | off |

## Keeping fno on the machine: codesign and updates

On macOS, `fno update` signs each binary it places, and the signature sets what every launch costs. A notarized binary from a CI release keeps its signature, since a local re-sign strips the notarization. The `fno` image (launchd launches it for the daemon lane) takes the Developer ID identity in your keychain. Its grants and its Login Items label survive every update. Every other binary is signed ad-hoc under a fixed identifier (dev.fno.fno, dev.fno.fno-agent, and so on). The fleet launches those several times a second. Under load, an un-notarized Developer ID copy of `fno` started in 9.7 s on average, against 7.3 s ad-hoc. An ad-hoc signature is keyed to the file hash. A permission granted to `fno` or `fno-agent` itself resets on update. A command run from a terminal uses the terminal's grants. Notarized release binaries remove the tradeoff. The real identity checks are `codesign --verify --strict` and the Authority chain in `codesign -dv`. An `spctl -a` rejection on a bare CLI binary comments on the file shape, never on the identity. If the repository holds the two certificate secrets below, CI signs the macOS release binaries. If it also holds the three App Store Connect secrets, CI notarizes them. Without the certificate secrets, CI prints one notice and ships binaries without a Developer ID signature.

| Secret | Holds |
|---|---|
| `MACOS_CERT_P12_BASE64` | The Developer ID Application certificate (team GQHC8CPYGZ) as a `.p12` file, base64 encoded |
| `MACOS_CERT_PASSWORD` | The password of that `.p12` file |
| `APPLE_NOTARY_KEY_P8` | The text of the App Store Connect API key (`.p8`) |
| `APPLE_NOTARY_KEY_ID` | The key ID of that API key |
| `APPLE_NOTARY_ISSUER_ID` | The issuer ID of the App Store Connect team |

The same secrets sign and notarize `fno-app.app` in the desktop app release job. The two certificate secrets alone give a Developer ID signature with the hardened runtime. macOS keys privacy grants to the team, so they stay put across releases even before notarization. Notarization and stapling need the three App Store Connect secrets as well. If those are missing, CI signs, skips notarization, and prints one notice that names what it skipped. A bare binary cannot carry a stapled notarization ticket, so Gatekeeper checks the notarization online.

### Creating the notary key and setting the three secrets

Only the Account Holder or an Admin can create a Team API key. The key is a `.p8` file that Apple lets you download once.

1. Sign in to [App Store Connect](https://appstoreconnect.apple.com) with the team that owns the Developer ID certificate (GQHC8CPYGZ).
2. Open Users and Access, then the Integrations tab, then App Store Connect API, then Team Keys.
3. Click the plus button. Name the key (for example `fno-notary`) and give it the Developer role. Developer is enough for `notarytool`.
4. Click Generate, then Download API Key. Save the `AuthKey_<KEYID>.p8` file now, since Apple offers it once.
5. Note the Key ID in the key's row. Note the Issuer ID at the top of the Team Keys page.
6. Set the three secrets from the repository (run `gh auth status` first to confirm the account can write secrets):

```bash
gh secret set APPLE_NOTARY_KEY_P8 --repo fnodotdev/fno < AuthKey_<KEYID>.p8
gh secret set APPLE_NOTARY_KEY_ID --repo fnodotdev/fno --body "<KEYID>"
gh secret set APPLE_NOTARY_ISSUER_ID --repo fnodotdev/fno --body "<issuer-uuid>"
```

7. Delete the local `.p8` or move it to a password manager. The next release run notarizes with no further change. Check `gh run view <run> --log` for the notarization step instead of the skip notice.

## Keeping fno up to date

### Update a release install

Run `fno update`. It installs the newest GitHub release. After it, run `fno restart` once. Your agents keep running. The update and the install line restart an older daemon themselves. Each release also sets the oldest version that still works. Below that version, `fno` refuses every command except `fno update` and `fno doctor`, and it prints the fix.

Plugin updates are separate. In Claude Code, run `/plugin update`.

### Update a source build

From the clone, pull the changes and rebuild:

```bash
git pull
fno update             # rebuild the Rust binaries from the clone
fno restart       # restart the daemon on the new build
```

A running process keeps its old code until it restarts. `fno restart` restarts the agents daemon. It also restarts each mux server that has an old protocol version and shows no live pane. Your workers keep running.

> **Warning:** `fno restart --mux` restarts every live mux server, including those that show live panes. Each attached screen disconnects, so attach again afterward. The panes keep running, and the command refuses to end a pane that cannot survive the restart. If `fno doctor` reports that a running mux server is older than the installed binary, use it. Otherwise, leave it out.

In a running Claude Code session, update the plugin or start a new session to load new skills and hooks.

### A source install that refuses to update

A source install built before the Python removal refuses `fno update`. The installed binary asks for a `pyproject.toml` that the checkout no longer has. The check rides the installed binary, so no rebuild inside the checkout clears it. Install the published release instead:

```bash
curl -fsSL https://fno.sh | sh
```

The script installs the release tarball into `~/.fno/install/bin` and links it from `~/.local/bin`. If `PATH` lacks the directory, the script adds `~/.local/bin` to your shell profile (set `FNO_NO_MODIFY_PATH` to skip it). The script never removes an old `~/.cargo/bin/fno`. Check which binary wins: open a new terminal and run `command -v fno`. If it prints `~/.cargo/bin/fno`, the old cargo binary still comes first. Remove it with `cargo uninstall fno`, or put `~/.local/bin` first in `PATH`.

### Move from the old Python wheel

The wheel from `uv tool install fno` is frozen at 0.4.8. Run `fno update` twice. The first run upgrades the wheel. The second run installs the release binaries in `~/.fno/install/bin`.

- If the first run stops with `Could not locate the fno CLI source`, run `uv tool upgrade fno`. Then run `fno update` again. Version 0.4.4 and older stop this way.
- If the move fails, `fno` names the command and waits one hour before it tries again.

## Uninstall

Run it from a plain terminal, not from inside an fno mux pane:

```bash
fno uninstall --dry-run    # list every item found; change nothing
fno uninstall              # ask once, then remove them all
fno uninstall --yes        # no question; needed when stdin is not a terminal
```

It removes each item through its own uninstall command, in this order:

1. The launchd agents (`~/Library/LaunchAgents/sh.fno.*.plist`), plus any autocorrect agents or crontab block an old install left.
2. The Claude Code and Codex plugins, their `fno` or older `footnote` marketplaces, Claude Code's leftover copy of the plugin, and the OpenCode plugin files.
3. The hooks fno added to `~/.claude/settings.json`, `~/.gemini/settings.json` and `~/.codex/config.toml`. Your own hooks stay.
4. The `uv` tool, the Homebrew formula and the bootstrap cache. When the install script installed `uv` itself, `uv` is listed too.
5. The daemon and the mux sessions, which it stops. Then fno's own files in its cache folder (`~/Library/Caches/fno`, or `~/.cache/fno` on Linux). A file there that fno did not write stays, and the leftover list names it.
6. The `cargo` binaries, `fno` last.

`~/.fno` stays, and so do the logs in `~/.local/state/fno`. `--purge` deletes it too, after you type `purge`. It holds your backlog and any worktrees under `~/.fno/worktrees`, so commit or push that work first. The run ends with a list of anything named fno that is still on `PATH`, in `LaunchAgents`, in a plugin cache or running. Exit 0 means that list is empty. It also names each `~/.local/bin` PATH line in your shell profiles by file and line. Other `uv` tools share that line, so uninstall never removes it, and it does not change the exit.

## Next

- [Quickstart](quickstart.md): your first PR with fno.
- [Troubleshooting](troubleshooting.md): the failures first runs hit.
