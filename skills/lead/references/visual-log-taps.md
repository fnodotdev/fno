# Visual Log taps

Each project's Visual Log page carries an Approve and a Change button on every entry. A tap writes a row to the page's database. The fleet's reader session reads new rows every 15 minutes, records each one, mails the PR's worker and lead, and writes an ack row back. It reads every registered lead review board the same way (see Review boards below). The page then shows Recorded, Stale or Not recorded under the buttons. Before the ack it shows Waiting. The reader is fleet-owned: a liveness probe and its repairs live in skills/visual-log-reader/ (SKILL.md and scripts/ensure-reader.sh).

The page template is [../assets/visual-log-v3.html](../assets/visual-log-v3.html). The visual-log decision (`visual-log:per-project`) names each project's current page.

## Why a new page

The claude.ai server declares a database only on a page that one account alone wrote. A page another account has edited can never gain one. So a new log page starts from the template, gets its capabilities declared before anyone else writes to it, and only then takes entries. The declaration survives later republishes and writes by other accounts.

Declare this, then seed `config/approvers` with the owner's viewer id (`db_whoami`):

```json
{"db": {"rules": [
  {"path": "taps", "read": "view", "write": "admin"},
  {"path": "taps/{self}", "read": "view", "write": "interact"},
  {"path": "acks", "read": "view", "write": "admin"},
  {"path": "config", "read": "admin", "write": "owner"}]},
 "user": {"scopes": ["profile", "email"]}}
```

The owner shares the page with the user's organization at Contributor level. A Viewer cannot write, so a Viewer's tap fails with "Not saved". Under the `{self}` rule a viewer writes only the tap doc that carries their own id. So the doc id proves who tapped.

## Data

- `taps/<viewer id>`: `{rows: {"<pr>-<head 12>": {pr, repo, node, head, verdict: "approve" | "change" | "reject", note, at}}}`. The page writes it.
- `acks/<viewer id>`: `{rows: {"<pr>-<head 12>": {state: "recorded" | "stale" | "refused", detail, at}}}`. The reader writes it. An ack older than its tap does not show. A new tap reads Waiting again.
- `config/approvers`: `{ids: [...]}`. The viewer ids of the user's accounts. Only the owner writes it. A guest account shows no email, so the list holds ids, not emails.
- `verdicts/<entry id>` (a lead's review board, not a v3 page): `{at, by, entry, head, node, pr, verdict, note, reader_ack, lead_ack}`. The board page writes it. The reader writes `reader_ack` as `{state: "recorded" | "stale" | "refused", detail, at}`. The lead writes `lead_ack`.

## Review boards

Make a board from [../assets/review-board.html](../assets/review-board.html). It is the one template for a review page. It has Approve, Request changes and Reject buttons. A notes box saves with any of them. Each tap writes `verdicts/<pr>-<head 12>`. Fill `ENTRIES` and the two placeholders. Declare the database rules before anyone else writes, then register it as below. If a page template under `skills/*/assets` writes verdicts without Approve, Reject and a notes box, `scripts/ci/check-review-page-controls.sh` fails CI. A tap's `verdict` is `approve`, `change` or `reject`.

A review page shows one frame, never a side-by-side pair. A Before and an After toggle flips that frame between the two shots. A Light and a Dark toggle picks the theme. The eye compares one place. Under the frame sit the Approve, Make changes and Reject buttons and one notes field. A tap saves the verdict and the notes together to the `verdicts/<pr>-<head 12>` row for that PR, and the lead reads it each beat. The reference page is `internal/fno/mux/review-pr1346-toggle/index.html` in the vault.

One standing fno-app reviews artifact holds 5 to 10 reviews. Never publish one artifact per PR. Its slug is `c3577d02-e8fb-435f-a088-5af1fb47d01a` (https://claude.ai/artifact/R84AugmroYQczdJwYcKJwT). Its top section, Waiting on you, lists each step only the user can take. Examples are a secret to set or a label to remove. Each step carries a Mark done tick saved to `asks/<id>` in the page database. A user-only step goes on that page, never only in chat, because a CLI line in chat is easy to miss. The page is shared per product, not per lead. The user ruled this on 2026-12-17, and it supersedes the one-page-per-lead rule in D3482. Each beat, the lead reads the `verdicts` rows for its PRs and `asks/<id>`.

A lead with a review board (D3482) registers it once with `fno backlog note <epic> "Review board: <slug> <url>"`, carrying the full page URL beside the slug. The reader reads URLs mechanically. A bare slug forces a guess. If the board moves to a new slug, post it again. The reader runs `fno backlog find --notes "Review board:"` each beat, reads each slug's `verdicts`, and turns a new row into a `Board verdict:` note on the row's node. That note mails the node's holder and the epic's lead. A board the reader's account cannot read is reported by slug. It is escalated once per slug with a `Board unreadable:` note on the epic (the reader skill owns the leg). Your own beat read is the backstop only while your account can still read the page. On 2026-11-28 the reader's and the lead's reads refused together. The repair for a refused or dead board has three steps. Re-create the page from the template. Declare its database before anyone else writes to it (the rule above). Post a fresh `Review board:` note with the new URL. Read the verdict notes back with `fno backlog find --notes "Board verdict:"`.

## Add an entry

An entry asks the user for a tap. Probe the reader first: `bash skills/visual-log-reader/scripts/ensure-reader.sh check`. Exit 1 means the reader is down and a tap lands nowhere. Do not post the entry. Run the repair the probe names, then probe again. The merge gate's look request runs the same probe. If the reader is down, the request says so.

Prepend one object to the `LOG` array with `edit_version` (replace `const LOG = [\n` with the array opener plus the new line). `head` is the full sha of the PR head the shots show. Publish in three steps. First, stage and save in one command: run `fno agent internal target visual shot-save <node> <png...>`. It writes the head-keyed vault copy and stages a publishable copy at `.fno/visual-log/` inside your own checkout under the same name. A worker needs no lead step and no manual copy. The artifact client refuses a path under `$CLAUDE_JOB_DIR/tmp` (your job tmp dir) or under the vault root. The refusal reads "only files this session is allowed to read". A path inside your own checkout needs no extra grant. Second, upload the staged copies with `publish_files` in patch mode and cite them by relative path. Third, the vault copies exist because the same command wrote them. Never ask the user to /add-dir a job tmp dir or a vault path. Only the user answers prompts, and a remote user cannot run /add-dir. A refusal means stage again inside your checkout. The next round reads its before pair from the vault at the base head instead of regenerating it. Newest PR first. A push to the PR makes a new head. Add a new entry for it and keep the old one. Taps on the old entry read Stale.

Every entry lists what to judge and what was not checked. Set `judge` to the things the user looks at and decides. Set `unchecked` to what you did not check or show. The named gaps sit beside the shots. The page renders both lists above the buttons. An entry with neither list is incomplete. Do not post it. The user judges against a named list, not a guess at what the shots cover.

Last, record the entry on the PR's node: `fno backlog note <node> "Visual Log entry: PR <pr> head <full head> on <page slug> by <your lead name>"`. The page lives on claude.ai, out of the merge gate's reach, so this note is the gate's record that the user was asked. A paint PR with an open entry does not merge. `fno do pr merge` refuses with `visual_look_pending` and names the entry and the lead to ask. A `Visual Log: Approve` or `Board verdict: Approve` note from the reader at its head closes it. A Change or Reject tap keeps it open. Only the newest entry on each page counts, so the entry you post for a new head replaces the old one.

## The reader

The reading loop is fleet-owned, not a lead duty. One spawned session runs it. The beat procedure and the repairs live in [skills/visual-log-reader/SKILL.md](../../visual-log-reader/SKILL.md). The probe is `ensure-reader.sh` beside it. Never arm a per-session reader: two readers double-record approvals, and a lead's cron dies with the lead.

## Before you rule a look

Read what the user already said about this surface. Run `fno backlog find --notes "Visual Log: Change"`. It prints every Change note, newest first, in the user's own words, with the node and the date.

Pick the notes that name the same surface as the PR under look. Write the ruling with one row per complaint. Quote the complaint verbatim, then give a verdict at the PR head and cite the shot that shows it by its absolute path. A ruling quoted off the page, in mail or a node note, keeps the absolute path. The page entry's own asset links stay relative (see Add an entry). A table with a "User complaint" column and a "Verdict" column is the shape.

A ruling that lists no complaints is incomplete. Do not post the entry for it. When no Change note names the surface, say so in the ruling and name [mux-design-system.md](https://github.com/fnodotdev/fno/blob/main/docs/architecture/mux-design-system.md) as the rulebook you used.

Check platform convention before ruling a literal build through. The user's words name the outcome they want, not the mechanism. When the literal mechanism fights a platform convention (menu accelerators, keyboard navigation, standard gestures), name the conflict and the convention in the ruling. Do not pass the literal build. The specimen class: a literal "prefix + ?" ask built as Cmd+1 through Cmd+4 bindings, against macOS convention.
