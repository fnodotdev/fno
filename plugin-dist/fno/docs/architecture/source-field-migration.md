# The `source` field: `adopt` became `intake`

Every backlog node that comes from a plan carries a `source` field. New nodes carry `"source": "intake"`. Old nodes can still carry `"source": "adopt"`. Both words mean the same thing.

## For users

You do not need to do anything. The script that rewrote old rows was Python, and it left with the Python runtime. No replacement exists. Do not edit the backlog store by hand to change the word.

## For contributors

- `crates/fno-agent/src/backlog/intake.rs` writes `intake` on every new node from a plan.
- If you write code that filters on `source`, accept both words. Old rows and restored backups keep `adopt`.
- A new migration belongs with the others in `crates/fno-agent/src/backlog/migrations.rs`. Each one there is a dry run by default and needs `--apply` to write.

## History

<!-- docs-drift-ok -->
The command `fno backlog adopt` was retired on 2026-04-27.

Its replacement is `fno backlog intake`.

The private Python names and the field value followed on 2026-05-02. The success line changed from `adopted <id> into backlog` to `intake <id> -> backlog: "title"`.
