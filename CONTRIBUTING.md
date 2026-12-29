# Contributing to F[no]

Welcome. This guide covers the dev environment, how to run the tests and gates locally, and the conventions a PR is expected to follow.

## Development setup

You need `git`, `gh` (signed in), `jq` and a stable Rust toolchain from [rustup](https://rustup.rs). The Python contract tests also need [uv](https://docs.astral.sh/uv/).

1. Clone the repository and enter it:

   ```bash
   git clone https://github.com/fnodotdev/fno.git
   cd fno
   ```

2. Run the setup script:

   ```bash
   bash scripts/setup.sh
   ```

   The script checks the tools and creates the state folders. If your machine has no `fno` command, it also installs the released one. [Local clone](docs/install.md#local-clone) describes each step.

### The installed command and your build

The `fno` on your PATH is the installed command. It does not contain your changes. To run your changes, build the two binaries in the clone:

```bash
cargo build --manifest-path crates/fno/Cargo.toml --bin fno
cargo build --manifest-path crates/fno-agent/Cargo.toml --bin fno-agent
./crates/fno/target/debug/fno --version
```

> **Warning:** A development build uses your real `~/.fno` state. Before you run a command that writes, follow [Sandbox a shell reproduction](docs/path-config.md#sandbox-a-shell-reproduction). Setting `FNO_HOME` alone does not protect your backlog.

## Running the tests

CI builds and tests each pull request. Run the tests for the files you changed, and leave the full suite to CI.

Before you run tests, send their state to a temporary folder, as CI does:

```bash
export FNO_HOME="$(mktemp -d)" FNO_AGENT_HOME="$(mktemp -d)"
```

Each crate under `crates/` has its own Rust tests. To run one test module:

```bash
cargo test --manifest-path crates/fno-agent/Cargo.toml --lib claude_ask::tests
```

The integration tests of `fno-agent` start processes and share sockets. Run them one at a time, as CI does. To run one file, replace `'*'` with its name, for example `spawn_routing`:

```bash
cargo test --manifest-path crates/fno-agent/Cargo.toml --test '*' -- --test-threads=1
```

The Python tests under `tests/py/` check the built binaries from the outside. Build both binaries first, then run the tests from the root of the clone:

```bash
uv run --with pytest --with pytest-timeout --with pyyaml --with psutil \
  pytest tests/py -m 'not slow_e2e and not smoke and not e2e'
```

`tests/py/pytest.ini` defines the markers and the time limit for each test.

The shell tests are under `tests/`. Run the ones that cover your change, for example `bash tests/test_config.sh`. The [testing guide](docs/testing-guide.md) describes each group.

### Repeat the socket tests under load

The `claude_ask` socket tests wait for observed signals, so they must pass on a busy machine. If you change `crates/fno-agent/src/spawn/claude_ask.rs`, run them in a loop while other work uses the processor:

```bash
for i in $(seq 1 50); do cargo test --manifest-path crates/fno-agent/Cargo.toml --lib claude_ask::tests || break; done
```

## Start with an issue

Open a GitHub issue before sending a pull request. The issue states the problem: what breaks or is missing, and who hits it. Link it from the PR with `Closes #<number>`. A pull request from outside the project with no linked issue gets a comment asking for one. An agent then reads the linked issue to judge whether the work fits the project's direction. Accepted work is planned from the backlog and credits the outside author as a co-author.

## Gates your PR must pass

CI runs these on every PR (`.github/workflows/`):

- **cli-ci** runs the `fno-agent` Rust tests, the Python contract tests and the shell tests. It also checks that generated files match their sources.
- **rust-ci** runs `cargo fmt --check`, `cargo check` and `clippy` on the crates.
- **guards** runs the small repository checks in `scripts/ci/`.

If you edit a capability or merge-posture table, rebuild and commit the regenerated copies. `generated-artifacts.tsv` names the command for each generated file.

Run these locally before pushing:

- **Skill-bundle freshness.** Driver skills are self-contained; shared content is assembled at build time from `skill-bundles.yaml`. If you edit a file that is a bundle source (a shared script, a `references/` doc, or a subagent prompt), regenerate and verify:
  ```bash
  bash scripts/generate-skill-bundles.sh
  fno doctor bundle check          # must report "skill bundles fresh"
  ```
- **Format and size.** Run `cargo fmt --check` in each crate you changed, and `bash scripts/ci/check-file-budget.sh`.
- **Static checks** in `scripts/ci/`: `check-no-hardcoded-paths.sh`, `check-no-stale-skill-refs.sh`, `check-value-reads.sh`. Run the one that covers your area.
- **Prose style.** Run `fno doctor lint style` on any markdown you changed.

## Skill self-containment

Driver skills (`/target`) must stay portable to any markdown-aware runtime. CI enforces two invariants: no `${REPO_ROOT}/scripts/` references, and no `Skill()` runtime calls between driver skills. Reuse shared content through the bundler, not through relative paths. The bundle sources are listed in `skill-bundles.yaml`, and `fno doctor bundle check` gates their freshness.

## State files are CLI-owned

Never hand-edit `~/.fno/db/graph.db` or the session manifest `target-state.md`. Read the manifest with `fno do state show`. Change the backlog with `fno backlog`. A pre-tool hook refuses a direct write to either before it lands. See `skills/using-fno/SKILL.md` for the full surface map.

## Conventions

- **Vocabulary.** F[no] uses **target** as the command for autonomous delivery. We do not use "AFK", "autonomous coding agent", "background agent", or generic search terms. The distinctive command is the brand. PRs that introduce generic terms will be asked to rename.
- **Surgical changes.** Touch only what the change requires. Match the surrounding style. Don't refactor adjacent code that isn't broken.
- **Tests first** for behavior changes: a failing test that captures the bug or feature, then the code that makes it pass.

## Security

Do not file security issues as public issues or PRs. See [SECURITY.md](SECURITY.md).
