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

The preview shows invented rows in a throwaway demo root, grafted for real with `--layout fno-panels/review-desk`. Re-shoot it with a branch-built fno:

```
scripts/ops/mux-demo-snapshot.sh --format png --mod-pane review-desk --size 200x44 --out plugins/fno-panels/layouts/review-desk/preview.png
sips --cropToHeightWidth 740 2900 --cropOffset 755 470 plugins/fno-panels/layouts/review-desk/preview.png
```
