# Review desk

The calling pane on the left, the review ledger beside it, so a merge check never leaves the terminal.

## What it shows

Two panes, side by side: the pane you pressed from, unchanged and still running, and `fno-panels/review-ledger`'s table of recent reviews.

## What it runs

Nothing of its own. It is a layout: the host grafts the two panes with

```
fno mux layout graft --at <pane> --layout fno-panels/review-desk
```

## Apply it

```
fno config plugin activate plugins/fno-panels
fno mux layout graft --at current --layout fno-panels/review-desk
```

From the Mods page: select "Review desk" under fno-panels, and press "Add beside this pane" or "Open in a new tab".

## Maintainers: re-shoot the preview

The shipped preview is a placeholder mockup, not a real shot: `mux-demo-snapshot.sh`'s `--mod-pane` only covers a single mod's own preview today, and shooting a grafted two-pane layout needs that script extended first. Until then this file's own picture stands in.
