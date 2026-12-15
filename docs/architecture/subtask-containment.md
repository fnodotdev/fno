# Subtask containment

`contained_in` is the field that says: this node ships inside another node's PR. It has no PR of its own and never dispatches alone. The owner's merge closes the row only on a name: the owner PR's body closure line or a commit message. Without a name the child stays open. Reconcile notes the owner PR (see Surfaces). A PR that built none of its passengers must not erase them.

## Readers

Three surfaces read the field, and all three refuse or hide the contained node:

- `selection_guards` (`crates/fno-agent/src/backlog/backlog_ready.rs`) reads it before every ancestor walk and returns `contained:<owner>`, which holds the node out of autonomous dispatch.
- `redirect_if_contained` (`crates/fno-agent/src/gate/target_start.rs`) is the named-dispatch half: naming a contained node exits 2 with `ships inside <owner>'s PR` and claims nothing.
- When the owner's PR merges, `cascade_close_contained` (`crates/fno-agent/src/backlog/closures.rs`) closes each contained child the merge evidence names, stamping `shipped inside <owner>` on it. A child with no evidence stays open (see Surfaces).

A fourth rule rides the same field. Only a child that is NOT contained in its parent makes that parent a container, in `_container_ids`. An owner whose every child is contained is a delivery unit, so it drains instead of sitting undispatchable forever.

## Writers

Two commands stamp the field, both through the shared guards in `cli/src/fno/graph/_contain.py`:

- `fno backlog decompose <epic> --groups '[{adopt: [...]}]'` folds named nodes into a group child while authoring its plan fragment. A plan-less epic is refused there and told to blueprint first. `fno backlog contain` refuses an epic owner too. An epic ships no PR of its own. Name a feature node as the owner. To keep a node dispatchable under the epic, set `parent=<epic>`.
- `fno backlog contain <owner> <id>...` folds existing nodes into any not-done, live owner, with no plan and no group scaffolding. It stamps `contained_in` and `parent` in one locked mutation, atomically across the batch. The command name matches the field: `contain` stamps `contained_in`. An earlier `adopt` command was a retired alias for `backlog intake`, so the name stays retired.

`fno backlog contain --release <id>...` is the direct inverse. It lifts each named node out of its owner in one locked mutation, and refuses a node that is not contained. `fno backlog update <id> parent=null` also un-contains a node, as it moves it away. The release also drops the PR refs the containment bind inherited from the owner and records `released_from`. The owner's `Fixes` line then no longer closes the node. Containing it again clears the marker.

## Surfaces

`fno backlog contain <owner> <id>... --surface <repo-relative-path>` stamps `containment_surfaces` on each contained child. Pass the flag once per path. A child closes on its owner's merge only on a name: the owner PR's body closure line or a commit message. A changed file that matches a declared surface is a hint and never closes. A PR ref the child shares with the owner is a hint too. Either way the child holds, and reconcile reports it with the owner PR. PR numbers interleave across repos, so a ref binds only with both repo slugs known and equal. A declared child with no match, no bind and no name releases the containment. The row drops `contained_in` and the owner's PR refs, keeps `parent`, and records `released_from`. The row stays open and dispatches again. An undeclared child with no evidence also stays open. The merge holds it, and reconcile reports it with the owner PR. A PR that built none of its passengers must not erase them. The stranded sweep runs the same gate with no gh evidence, so it closes nothing: a declared child releases, every other child holds. Name a held child in the owner PR body's `Fixes` line, or close it by hand. Closes made before this rule are listed by `fno backlog reconcile --audit-contained`, and `--apply` reopens each one with a note.

## Guards

`contain_into` runs its guards in order. A live worker on the target refuses the fold: a node someone is building is a delivery unit in practice. Then a cycle check. Then the one-level check: a target with children leaves those children dispatchable while their parent closes. Then the mid-flight check: an open PR or accrued cost is independent delivery evidence, and a node carrying either is refused while not done. A done node with a PR or cost is parented but containment is withheld, loudly: it already shipped on its own.

A dead owner, deferred or superseded, is refused outright by `refuse_dead_owner`: a dead unit's merge never closes its children, so only `contain --release` ever frees them.

## Contain, not defer

Defer and containment answer different questions and are released by different hands. Defer is a judgement any groom pass can make, it hides the row from the board, and a contained row stays visible. Containment is released only by the owner's merge cascade or by moving the node away. Never defer a node to mean "this ships with that PR": contain it, then undefer, so the node is never armed for dispatch in between.
