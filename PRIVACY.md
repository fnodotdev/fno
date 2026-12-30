# Privacy

Footnote is an open-source workflow plugin. It stores project state, text from agent conversations, and configuration on the user's machine. User prompts and selected project context go to the AI provider they invoke under that provider's terms. Footnote runs locally and does not operate a hosted service.

## Your agent conversations

Claude Code, Codex and other agent CLIs keep each conversation as a file on your computer. Footnote reads some of these files. The setting `user.learn_from_conversations` decides how far it goes. It is off by default.

**Your own conversations** are the ones Footnote did not start and where no Footnote command or skill ran. With the setting off, Footnote keeps no words you typed in them. The exceptions are the saved copies and `store.remote_url`, both off by default and described below. These parts still open them, and keep only what the table says:

| What reads | What it opens | What it keeps |
|---|---|---|
| Token count in the desktop app | Every Claude Code and Codex conversation, older ones too | Token numbers and file paths, in `~/.fno/agents/intel/token-totals.json` |
| Codex usage, if you added a Codex account to the config | Recent Codex conversations | Your rate-limit numbers |
| Session list and team page | Conversations that run now, and background jobs you started with `claude --bg` | Ids, times and the title Claude Code gave the job |
| A check of work claims | A conversation that a work claim names. A claim that was left behind can name one of your own that ended | Nothing |
| Hooks in the open session | That conversation | Token use, ids and model names. If the agent writes a Footnote help tag, its reason, up to 500 characters |

**Conversations that use Footnote** are the ones it started, and the ones where you or the agent ran a Footnote command or skill. Footnote reads these in full, with either setting, to show status, find your requests and hand work over. It keeps text from them in these places:

| Folder or file | What it holds |
|---|---|
| `~/.fno/db/operator-capture/` | The messages you typed that are not marked as handled yet |
| `~/.fno/agents/intel/you-threads.json`, `requests-walk.json` | Your messages and the replies, for the You view and the Requests list |
| `~/.fno/agents/intel/rollups.json` | Up to 400 characters of up to 40 messages you typed in a session, from a report run by hand |
| `~/.cache/fno/fleet/activity.json` | Up to 240 characters of a message that says the computer is slow, from a report run by hand |
| `~/.fno/agents/events.db` | For Codex, each file path the sandbox refused, and the name of the conversation file |
| `~/.fno/state/recovery/` | Recent agent messages and terminal screens, to notice a provider outage |
| `evals/leads/` beside your plans folder | For lead sessions, the start of messages you typed, and the session's own summaries |

When a task has a short description, Footnote can give its worker up to 12 messages from the conversation that filed the task. They then go to the AI provider of that worker.

**With the setting on**, the You view and the Requests list cover your own conversations too. The background service then reads every conversation file on the computer, also from before you installed Footnote. When it reads a message as you correcting an agent, it keeps up to 280 characters of it. It removes mail addresses and known kinds of secrets first. It keeps these things:

| Folder or file | What it holds |
|---|---|
| `~/.fno/db/events.db` | The quotes, with the session and the project folder |
| `~/.fno/db/evals/golden-drafts/` | One draft test case per quote. A draft goes away after 30 days |
| `~/.fno/db/evals/traces/` | The quote and the last agent statements and tool names before it |
| `~/.cache/fno/corrections/cursors.json` | How far each file was read, and commands the agents ran, with their arguments |
| `~/.fno/agents/events.db` | The refused paths of your own Codex conversations too |

These stay on your computer, with one exception. If you registered a project that has an `evals/bank` folder, as Footnote's own repository does, Footnote sends quotes to an AI model to label them. It also turns quotes from that same repository into test cases and opens a pull request there. A quote from another project never goes into that pull request.

If you set `store.remote_url`, the last prompt and last reply of each listed session go to your own remote database. That includes background jobs you started with `claude --bg`, and `user.learn_from_conversations` does not change it. It is not set by default.

**Saved copies** have a setting of their own, `user.save_conversations`. It is off by default, for every conversation, also the ones that use Footnote. While it is on, Footnote writes a readable copy of each Claude Code or pi session to `~/.fno/db/saved-sessions/`, at compaction and at the end. The copy leaves out tool results. Footnote does not remove secrets from it. Both already keep their own file, so this is a second copy. Its use is that it stays after they clean up their old files. Footnote never deletes a copy.

You or an agent can also run a report by hand. `fno agent internal evals intel` and its `--fleet` form count the turns in every conversation of the project or the computer. With the setting off, they keep numbers and times from your own conversations, and no words. The reports that copy your messages out for evals refuse to run.

To change a setting, run `fno config set user.learn_from_conversations true` or `false`, or the same with `user.save_conversations`. `fno config set` lets only a person at a terminal turn one on. A project's config file cannot. If Footnote cannot read a setting, it counts as off. Turning one off deletes nothing. To delete what was kept, remove the folders above. The file `events.db` also holds the history of your Footnote work, so removing it removes that too. `fno uninstall --purge` removes all of `~/.fno`.

Versions up to 0.0.25 had neither setting. They read and kept all of this, and an update leaves it in place.

## The daily usage report: you opt in, or nothing goes

Footnote can send its maintainers one usage report a day, and only after you opt in. Nothing leaves your machine before you say yes. Run `fno doctor telemetry show` to see the exact report the next send posts. Run `fno doctor telemetry on` to read that report and answer yes or no at a terminal. The setup wizard offers the same question, and its default is no. An agent cannot say yes for you: `on` refuses without a person at a terminal, and no config key can turn the report on.

The report holds counts and identifiers only. It names the fno version, the install channel, the OS, the CPU arch, the UTC day and a random install id. It counts event kinds, harness names and model names. It never holds a prompt, code, a path, a title, a hostname, a machine id or free text. The full field list is in `docs/telemetry.md`. Each sent report stays on your machine under the agents home at `otlp_export/usage_report/sent/` (the last 30), so you can check what went.

The report goes to PostHog, a third-party analytics service, in a project kept for these reports. Only official release builds carry the PostHog key, so a source build or a crates.io build never sends. If `CI` is set, the report never sends.

You can turn it off at any time. Run `fno doctor telemetry off`, set `DO_NOT_TRACK=1` or `OTEL_SDK_DISABLED=true`, or set `[telemetry.usage_report] enabled = false` in config. When a later release adds a field, the report stops until you opt in again.

## Maintainer fleet arms

Two more arms exist for the maintainers' own machines: eval events and usage events. Both ship off. Nothing leaves before the machine's owner turns an arm on in config and adds a token. An enabled arm sends identifiers and counts only, never prompts, code, paths, titles or free text. The usage events arm also sends the machine name, which is why it stays a fleet arm. It sends each `fno` command's path, exit code and duration. The path holds menu words only, never an argument. It also sends the name of each `fno:` skill a session invokes. It also sends one event per click or tap on a UI control in fno mux or the desktop app. The same holds for a page you open from your own bridge on this machine. An invitee's click or any other proxied click writes no row, because that person gave no opt-in. A port forward that reaches the bridge as this machine counts as you. Older builds recorded such clicks with no login, so fno cannot tell those rows apart. Each carries the control's stable id and the screen it landed in, never a label. The kinds and fields it sends are listed in `docs/telemetry.md`. `fno internal evals evals events` (and the same command with `--usage`) prints the exact batch the next beat posts, token redacted. The `OTEL_SDK_DISABLED` or `DO_NOT_TRACK` environment variable forces every arm off regardless of config.

Users control local state and can remove it from their machine. Source code and support requests are handled through the public GitHub repository.
