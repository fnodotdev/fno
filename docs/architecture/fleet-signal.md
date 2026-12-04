# Fleet signal table

Every fleet problem is a condition: one row in a table, and one store that decides when the condition speaks. A condition speaks when its key opens, when its state changes, and when its receipt deadline passes with the state unchanged. Every other repeat is quiet. The rows and the store live in `crates/fno-agent/src/runtime/signal.rs`.

## The rows

| Condition | Key | Speaks again when | Resolves when |
|---|---|---|---|
| `help` | `help:<node, else session>:<class>` | the reason changes, or the class's route still climbs | a different reason lands |
| `notice-route` | sha256 of the warning's `kind:node:cause` | 24 hours pass (`receipt_s = 86400`) | the receipt window passes |
| `provider-cap` | `provider-cap:<provider>:<reset epoch>` | never, for one reset | the lane returns after the reset |

Each row also declares what detects it, the holds it respects, its owner, its severity, and its remedy. The table in the source is the full row.

## Help repeats

A worker that restates one help on every turn files one `blocked` row, so the fleet feed shows one notice. The key spans the node, so two sessions on one node share it. A route that still climbs (an in-session class before its rung cap, a budget timer before the lead) writes every row, because the rung count is the climb. A quiet `wait` repeat keeps the session's re-check armed at the longest backoff.

## Provider caps

A cap is one provider and one reset. A member with no account record lands on a `<provider>:unknown` lane beside the account's lane, and both lanes alert once between them.

## Config

The rows are built in. A project or the global config overrides a row's receipt:

```toml
[signal.conditions.help]
receipt_s = 86400
```

`receipt_s = 0` waits for a state change. The help row reads the session's project config. The notice-route and provider-cap rows read the daemon's config.

## The store

`agents/conditions/open.json` under the agents home holds one entry per open key: the condition, the state it last spoke, its owner, and when it opened and last spoke. Every write runs under a file lock and prunes keys past their receipt and keys quiet for 7 days. A lock that cannot be taken speaks, so a stalled store never swallows a notice.

## Later weeks

Receipts that climb a ladder, holds such as a lead's park lease, and remedies such as `merged-not-live` and `session-zombie` join the table as rows. The proposal is the Fleet Signal System epic.
