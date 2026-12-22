# Config commands

Run `fno config --help` to see the configuration menu: `get`, `set`, `unset`, `history`, `setup`, `project`, `doctor`, `accounts`, `plugin`, and `status-sinks`. The remote gateway change replaces `status-sinks` with `remote` in the same slot.

Read and write settings with `fno config get KEY`, `fno config set KEY VALUE`, and `fno config unset KEY`. Use `fno config history` to inspect changes.

Provider routing lives under `fno config accounts route`. For example, `fno config accounts route ls` lists the route lanes. Use `fno config accounts usage --window` for the shared rate-limit window, with `--warn-seconds N` to set its warning threshold.

The `fno config plugin` group manages packs and the local development install. Use `fno config plugin install HARNESS` for the checkout, or `fno config plugin install GIT_URL` for a pack. A harness name in a pack-specific invocation is refused with both forms named.

Run `fno config doctor --paths` to print resolved state paths. Its actions are `emit-shell`, `shell-stub`, `verify`, and `handoff`. For example, `fno config doctor --paths shell-stub` prints the path to a config-aware shell stub. Use `fno doctor schema` to generate or check committed schema files, and `fno backlog active` to print the active backlog.

Previous spellings continue to run for one release. They print a notice on stderr and pass their remaining arguments to the new home. Run `fno config --help --all` to list these spellings.
