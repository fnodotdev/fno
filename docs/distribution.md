# Distribution

How `fno` reaches users. A release holds one program, `fno`, and a link `fno-agent` to it. Started by that name, `fno` is the agent program. `fno-app` ships only on its own `fno-app-v*` line (`release-app.yml`), never in these tarballs.

> **Three channels.** The nightly publishes itself. An rc or a stable release is a
> deliberate act behind the `release` environment approval click (runbook at the
> end of this doc). Nothing reaches crates.io as a side effect of merging.

## Two artifacts, one crate source

| Artifact | Built by | Installed by | Audience |
|----------|----------|--------------|----------|
| Standalone binary tarball (`fno`, and the link `fno-agent`) | `release-binaries.yml` | `curl -fsSL https://fno.sh \| sh` into `~/.fno/install/bin`, or Homebrew | every user |
| `fno-agent` crate | `release.yml` (stable promotion) | `cargo install fno-agent` / `cargo add fno-agent` | other Rust projects |

Target platforms: darwin-arm64, darwin-x64, linux-x64, linux-arm64. Windows is **built but not released** this phase. POSIX `flock` and Unix-socket IPC differ, and the named-pipe port is a separate spec. Its matrix row stays so the toolchain is exercised for the Phase 7+ deferral.

### Crate names

`fno-agent` and `fno` on crates.io are the publish targets. The supervisor crate is `fno-agent`. The front door crate `fno` publishes on crates.io too, for `cargo install fno fno-agent`. That command installs two programs into one bin dir, not a link.

### Symbols and CPU samples

The program ships without symbols, so a CPU sample of the daemon shows `???` for each function. The symbols of each build are in a file of their own. Fetch the file of your exact build and put it beside the binary. Then `sample` prints function names again.

```bash
bin="$(dirname "$(readlink -f "$(command -v fno)")")"
# A release or an rc, by its tag:
gh release download <tag> -R fnodotdev/fno -p 'fno-symbols-macos-arm64.tar.gz' -O symbols.tar.gz
# A main build from `fno update`, by the `crates_rev` that `fno version --json` prints:
gh release download bin-cache -R fnodotdev/fno -p 'fno-sym-<crates_rev>-macos-arm64.tar.gz' -O symbols.tar.gz
tar -xzf symbols.tar.gz -C "$bin"
sample <daemon pid> 5
```

- Names are still missing: the symbols are from another build. `dwarfdump --uuid` must print the same id for `fno` and `fno.dSYM`.
- On Linux the file is `fno.debug`. `gdb` and `perf` find it beside the binary.
- A panic log also shows addresses without the symbols.
- The bin-cache keeps the newest 15 main builds. Each release after v0.0.23 keeps its symbols.
- `cargo install` and a source build keep their symbols, so they need none of this.

## The frozen wheel (legacy)

PyPI stopped taking fno releases. The last wheel is 0.4.8, and none was built after, so the release needs no PyPI token. The wheel stays up for old installs. `uv tool install fno` puts a working front door on PATH. That front door (0.4.7+) moves the install to `~/.fno/install/bin` on its next call and retires the uv tool. No wheel is built or uploaded by this repo. The wheel workflow is deleted.

## Rust runtime for `fno agent` (default)

`fno agent <word>` execs the installed `fno-agent` binary. The route lives in `crates/fno/src/cli/agents_client_route.rs`. No Python process starts.

```bash
fno agent spawn --name worker-A --harness codex
fno agent session list --json
fno agent session stop worker-A
fno mail ask worker-A "hello" --harness codex
```

## Release channels (the runbook)

Three channels ship through `release.yml`. The nightly is automatic, and each green nightly also opens the day's rc candidate. An rc publishes with no click: its `release-rc` environment has no reviewer. A stable release costs exactly one approval click in the `release` environment. The publish secrets live there: `CARGO_REGISTRY_TOKEN` and `HOMEBREW_TAP_TOKEN`. Autonomy ends at the click.

### Nightly (automatic)

- The schedule fires daily. To run it now: `gh workflow run release.yml -f channel=nightly`. The workflow picks the newest default-branch commit whose `rust-ci` push run is green. Its newest ancestor `cli-ci` push run must also be green. The run then replaces the rolling GitHub pre-release named `nightly`. Version: `0.4.0.devYYYYMMDD`. No `v*` tag and no commit on main.
- Each scheduled nightly publish also dispatches the day's rc candidate at the same commit (below). A day where the nightly skips (nothing new since the last nightly) opens no candidate.
- Install: `FNO_INSTALL_TARBALL=<tarball asset url> sh fno.sh`. The release notes print the per-platform lines. Tomorrow's nightly replaces it. An install run from inside a nightly tree reads the tree's channel and installs the same tarball unprompted. Run standalone, `fno.sh` stays stable-channel.

### Release candidate (no click)

1. The candidate opens itself. The nightly publish dispatches `channel=rc` at the same green commit. That run builds and publishes the pre-release with no approval click. To open one by hand, run `gh workflow run release.yml -f channel=rc` for the newest green main commit. Add `-f sha=<commit>` for a specific one.
2. Judge it before you promote it: main green, no open p0, a day of your own use of the nightly. The run creates the `v0.4.0rcN` tag and its pre-release on GitHub. Candidates on the same base bump `rcN` (`0.4.0rc1`, `0.4.0rc2`, ...). After a stable promotion, the next candidate opens on the next unreleased patch. Main's version can still read the released one. crates.io is stable-only. `FNO_VERSION=0.4.0rcN sh fno.sh` pins one.
3. The rc job first pushes the candidate to its own branch, `release/v<version>rcN`. GitHub lets the job push a tag only while some branch holds each of its workflow files unchanged. By the time the stable tag comes, main can have changed one, so do not delete that branch. The stable run deletes its own candidates' branches once its tag is out. Main can also have changed one before the rc publishes. GitHub then refuses the branch. The rc still ships, and its run warns with the `git push` command that makes the branch. Run it with your own login. Until the branch exists, a stable run of that candidate stops before the builds and prints the same command.
4. A sub-crate bump marks the candidate. When the candidate's sha carries an `fno-mail`, `fno-proto` or `fno-agent` version crates.io lacks, it is a required patch release. Its title and notes name the unpublished versions, and the stable reminder opens after 1 day instead of 3. The cadence stays one candidate per day: ten bumps in a day still make one candidate. `bash scripts/release/pending-subcrates.sh` prints the same list for your tree.
5. When a candidate sits unpromoted for more than a day, the workflow opens one reminder issue naming it. It closes itself once a candidate ships. Candidates never stack. The next nightly-dispatched candidate cancels the older rc run, whether it waits or builds. A hand-dispatched rc cancels nothing.

### The release record

The lead records which sha the candidate holds, which PRs it includes, and which PRs joined later. The record lives at `<agents home>/releases/<release>.json`. A pin appends, so a moved pin stays visible:

```bash
fno agent internal pr authorized-merge '{"op": "release-pin", "release": "v0.4.1rc1", "base_tag": "v0.4.0", "sha": "<40 hex>", "repo": "<owner/repo>", "by": "lead", "reason": "first candidate"}'
fno agent internal pr authorized-merge '{"op": "release-join", "release": "v0.4.1rc1", "pr": 4051, "by": "lead"}'
fno agent internal pr authorized-merge '{"op": "release-show", "release": "v0.4.1rc1"}'
```

The pin reads the included PRs from `git log --first-parent <base_tag>..<sha>` in the cwd (or the payload's `repo_dir`). A join refuses a PR the pin already includes. A pin also moves the sha of a live merge freeze on the same repo. It never adds a PR to the freeze. Dispatch the rc run with the record's current sha: `gh workflow run release.yml -f channel=rc -f sha=<sha>`. Draft the notes from the record: `scripts/release/draft-release-notes.py <release> --record <agents home>/releases/<release>.json`. Joiners print under "Joined after pin". A candidate the nightly opens with no lead writes no record, and its notes fall back to the tag range.

### Stable (one click)

1. Write the notes. Run `scripts/release/draft-release-notes.py <rc tag>` on a machine with the vault checkout for a list to start from. Rewrite it for readers. Open with a paragraph that says how big the release is and what matters most. Then write one `### topic (about N PRs)` heading per area. A bullet can hold a few related facts. Put the PR numbers after each fact, like `(#12, #13)`. The full stop comes after them. End with `### Platforms`, `### Before you upgrade` and `### Known limits` where they apply. Those need no numbers. Merge it into `CHANGELOG.md` on main as `## [<version>] - <date>`. The stable run publishes that section as the release body, and adds the heading and the compare link. If the section, the paragraph, the topics or the bullets are missing, the run stops before the builds. It also refuses a pasted commit list. It names the fault. The run reads main as it was at dispatch, so dispatch after the merge.
2. Promote: `gh workflow run release.yml -f channel=stable`. With no `sha`, it promotes the newest `v*rc*` tag. A newer stable dispatch cancels an older stable run that still waits on the click, once its own builds pass. It never touches a run already approved. The tag push is the point of no return. A cancel after it leaves a tag with no release, pin, tap or crates. So the cancel reads only runs still waiting. Nothing auto-approves. The click stays with you.
3. The one click runs one job. First it creates the `v<version>` tag and GitHub Release as Latest. Then it opens the plugin catalog pin PR, bumps the Homebrew tap and opens the version-sync PR for main. Last it publishes to crates.io: the changed sub-crates first (`fno-mail`, then `fno-proto`), then `fno-agent` and `fno`. Before any upload it checks that `fno-agent` and `fno` pin each dependency at the version in that crate's manifest. A pin that differs stops the crates.io leg and names the pin to fix. The registry runs last so a refusal there cannot block the release artifacts a person installs. If the tag or the GitHub Release is missing, it does not run. A crates.io upload is permanent: a version cannot be re-uploaded. A re-run skips a version already on crates.io and re-uploads the release assets. A package over the crates.io 10 MiB cap refuses with 413. The run logs a warning that names the skipped crate. The rest of the release stands. A crate that pins the skipped one skips with its own warning.
4. The job never pushes to main: a repository rule rejects it. The nightly and the next candidate skip the released patch on their own. The version-sync PR cuts `version-sync/v<version>` and runs `scripts/release/sync-version.sh <version>`. This step runs before the crates.io leg, so it compares each crate against `TARGET`, the tagged commit, never the registry. `fno-agent` is raised whenever its version still matches TARGET's, changed tree or not. When `fno-mail` or `fno-proto` still matches TARGET's version and its crate folder differs from TARGET, it is raised too. It self-posts the guard status. For an off-cycle bump, run `scripts/release/sync-version.sh <next>`, land it, then verify with `scripts/release/sync-version.sh --check`.
5. Auto-merge is off in this repository. Neither PR merges itself: both open and wait. The job's summary carries each PR's link and its merge command. A lead checks CI, then merges on GitHub: `gh pr merge <n> --squash`. Never `fno do pr merge`: it refuses a PR with no bound node. When the repository setting that lets Actions create PRs is off, both push steps fail at `gh pr create` instead. Each one warns with a compare link and still ends green. Open both PRs from those links by hand.

### After stable publishes (the checklist)

Run this list the same hour the stable job finishes. The release is not done until every row holds.

| Row | How to check | If it is wrong |
|---|---|---|
| crates.io | `fno` and `fno-agent` read the new version on crates.io, and `bash scripts/release/pending-subcrates.sh` on the tag prints nothing (a warning may name a crate skipped for size) | Re-run the publish job; published versions skip |
| GitHub Release | `gh release view v<version>` is Latest with 10 assets: the `fno-agent` tarball and its `.sha256` for each of the four platforms, `fno-release.json` and `fno.sh` | Re-run the publish job |
| Release notes | The release body is the curated changelog, not the generated PR list | `gh release edit v<version> --notes-file <file>` |
| Plugin pin | `.claude-plugin/marketplace.json` on main pins `v<version>` | Not yet true right after the job finishes: a lead merges the open `plugin-pin/v<version>` PR, named in the job summary, on green CI |
| Version sync | `scripts/release/sync-version.sh --check` passes on main at `<version>` | Not yet true right after the job finishes: a lead merges the open `version-sync/v<version>` PR, named in the job summary, on green CI |
| Homebrew | `fnodotdev/homebrew-fno` `Formula/fno.rb` reads `version "<version>"` | Run the `homebrew-tap` workflow (`gh workflow run homebrew-tap.yml -f version=<version>`). It runs only the tap leg, behind one `release` approval |
| fno.sh | `curl -s https://fno.sh` matches `curl -sL https://github.com/fnodotdev/fno/releases/latest/download/fno.sh` | Nothing to do normally: the publish attached the script and the Worker follows `releases/latest` through a 5-minute cache. Still wrong past the cache window: [the fno.sh redeploy rule](#the-fnosh-redeploy-rule) |
| fno.dev | `curl -s https://fno.dev/install.sh` matches the same latest asset | Same as the fno.sh row: the fno-dev Worker follows the same URL |

The fno.sh row blocks every fno PR. The `channel (fno-sh-fresh)` CI row compares the served script with the newest stable tag. The row can run red for a few minutes after the tag lands while the Worker's cache expires, and it heals itself. A row still red roughly ten minutes after the publish means the Worker is not following: run [the fno.sh redeploy rule](#the-fnosh-redeploy-rule).

A deploy ships a whole site, not only the install script. fno.dev is the main site, and it also serves `/install.sh`. fno.sh is the install path and a small site. A deploy from fno-web `main` ships every change that landed since the last deploy of that site. Before a deploy, compare what `main` holds under `fno-sh/` or `fno-dev/` with what the site serves. When `main` carries a site change that still waits on a decision, deploy from the last deployed commit. For one isolated change, use a `fno-sh-deploy/<version>` branch.

### The fno.sh redeploy rule

The normal path needs nobody. A stable promotion attaches `scripts/install/fno.sh` from the resolved sha to the GitHub Release, so `releases/latest/download/fno.sh` names the new script the moment the tag lands. Both Workers, fno.sh and fno.dev, follow that URL and cache it for 5 minutes. The live site serves the new version within minutes, with no action from anyone.

The only manual step is the Worker redeploy. It belongs to a person as a deliberate act, never to a merge: the workflow fires on `workflow_dispatch` only. The trigger is a serve still stale past the cache window, or a 502 from fno.sh:

```bash
gh workflow run deploy-fno-sh.yml -R footnote-sh/fno-web
# isolating branch instead of main (see the deploy caution above):
gh workflow run deploy-fno-sh.yml -R footnote-sh/fno-web -f ref=fno-sh-deploy/v<version>
```

The workflow checks out the ref, installs with a frozen lockfile, runs the fno-sh test suite, and runs `wrangler deploy` with the repo's `CLOUDFLARE_API_TOKEN` secret. A deploy ships the whole fno-sh site at that ref, not only the install script.

Verify the live site two ways. By hand, compare bytes against the release the tag just published:

```bash
diff <(curl -fsSL https://fno.sh) <(curl -fsSL https://github.com/fnodotdev/fno/releases/latest/download/fno.sh)
diff <(curl -fsSL https://fno.dev/install.sh) <(curl -fsSL https://github.com/fnodotdev/fno/releases/latest/download/fno.sh)
```

In CI, the `channel (fno-sh-fresh)` row is the standing verdict: green means the served bytes match the newest stable tag.

A stale serve is not always a stale Worker. When the Worker cannot reach the source, it fails closed to the last good copy in KV. A broken source fetch then serves stale bytes with a 200. When the stored copy answered, `curl -sI https://fno.sh | grep -i x-fno-script-source` names `last-good`. The Worker's `fno_sh_served` PostHog events carry the same fact as `source: last-good`. Either tell means the source, the release asset or GitHub, needs a look before any redeploy.

The stable job opens two PRs with `GITHUB_TOKEN`. The repository setting "Allow GitHub Actions to create and approve pull requests" must be on. When it is off, the branch is pushed and the step fails red with a compare link. The tap and the version sync still run. Open the PR from that link. Until it merges, main pins the previous release and a fresh install gets the previous plugin.

### Rehearsal (fork, `dry_run`)

Dispatch `release.yml` on your fork with `dry_run=true` for any channel. The rehearsal runs `cargo publish --dry-run`, skips the tap, and creates the GitHub Release as a draft. Give the fork a `release` environment with one required reviewer to exercise the click itself. Never rehearse a real publish in the real repo: the registry is permanent.

### First-time setup (one-time)

- [x] Publish the real crates. `fno` and `fno-agent` shipped at 0.0.17 (`cargo search fno`). The `fno-proto` and `fno-mail` line later restarts at 0.0.1, and the old versions get yanked. The release job publishes all four, `fno-proto` first and `fno-agent` last. The approval click is the owner's yes. The `cargo` row of `install-channels` expects pass.
- [x] Set the `release` environment secret `CARGO_REGISTRY_TOKEN` for crates.io.
- [ ] Replace the `release` environment secret `HOMEBREW_TAP_TOKEN` with a fine-grained PAT that has Contents read and write on `fnodotdev/homebrew-fno`. The secret set on 2026-11-11 never pushed. The v0.0.17 tap leg failed with `fatal: Authentication failed`, and every earlier bump landed by hand. The tap repo is public, so a clone works with any token, and only the push proves write access. `scripts/release/bump-homebrew-tap.sh` now probes the token first and names a rejected token apart from one that lacks write. After the swap, run the `homebrew-tap` workflow once to prove the CI leg.
- [x] fno.sh channel: wired and served at `https://fno.sh`. Every stable publish attaches `scripts/install/fno.sh` as a release asset. `releases/latest/download/fno.sh` therefore always names the newest stable's script. The published copy is byte-identical to that tag's tree.
  - **Script changes ride stable promotions:** the publish job reads the script from the resolved sha. Promote a stable, and the URL serves the new bytes. No pin bump, no redeploy.
  - **Both Workers moved on 2026-11-14:** fno-sh and fno-dev follow `releases/latest/download/fno.sh` with a 5-minute cache and a KV last-good fallback. fno.sh no longer lags a fresh release. The manual redeploy path is [the fno.sh redeploy rule](#the-fnosh-redeploy-rule).
- [x] brew channel: the own tap repo is created, with `Formula/fno.rb` built from `scripts/install/homebrew/fno.rb`. The tap serves 0.3.1 for macOS. Each stable promotion re-bumps `url` and `sha256`. The 0.4.0 bump lands with that promotion's tap step. Move the tap by GitHub repo transfer + redirect. Never delete it. Deleting the old repo breaks that redirect, and every installed user resolves through it.

Version lockstep is no longer hand-maintained. `scripts/release/sync-version.sh` is the single propagation point. Its `--check` is the drift guard. If any surface lags the release version, the check fails.

A stable tag points at one stamp commit: the rc commit its proof ran against, plus the release's own version in every manifest. When the rc commit already carries that version, the tag points at the rc commit itself. The crates.io uploads build from the same commit, also on a re-run, whatever main holds by then. The pin PR and the version-sync PR move main afterwards.

The one exception is `buddy`: it versions on its own (0.0.1 today). Its marketplace entry tracks `main`, not the release tag. A buddy release is a PR that bumps `plugins/buddy/.claude-plugin/plugin.json`, never an fno stable promotion.

The `fno-mail` library crate versions on its own too. The registry line restarted at 0.0.1. Every crate stays on 0.0.x. After the next stable publishes the current line, the old versions get yanked: `fno-proto` 0.2.0 and 0.2.4, `fno-mail` 0.1.0 and 0.1.1. `fno-mail` 0.4.8 is already yanked. That is a separate step after the publish. `fno` and `fno-agent` take it by caret range at its exact manifest version (`version = "0.0.2"` today), which pins the patch on a 0.0.x line. `sync-version.sh` never stamps it. Bump `crates/fno-mail/Cargo.toml` in the PR that changes its API. A bump updates the exact ranges in both consumers with it. The bump marks the next daily candidate as a required patch release. If its version is already on crates.io, a stable release skips the `fno-mail` publish. The `crates-publish` dry run then builds `fno` and `fno-agent` against that published copy. An API change with no bump fails the PR, not the release. `fno` and `fno-agent` version apart. Only fno rides the release stamp. A fno-agent change bumps its own manifest. The publish freshness preflight refuses a changed crate still on a published version. The updater proves a download by the front door's package version.

The `fno-proto` library crate holds the mux wire contract and versions on its own too. Its line also restarts at 0.0.1. `fno` and `fno-agent` take it by caret range at its exact manifest version. A bump marks the next daily candidate as a required patch release, like an `fno-mail` bump. Raise `crates/fno-proto/Cargo.toml` in the PR that raises `PROTO_VERSION`: the bump guard fails a wire bump without it. Under 0.x an additive wire change bumps the patch. Removing or renaming a field bumps the minor, and the caret range in `crates/fno/Cargo.toml` moves with it. Release publishes `fno-proto` after `fno-mail` and before `fno-agent` and `fno`.
