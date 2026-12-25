# How the mux opens a file or link

The mux shows agent output in panes. Agents print paths to screenshots, PDFs, plans and source files. This page says how a click on such a path or link opens it: inside the mux in a viewer, or in an outside app. It records one design and the order of the slices that build it. Each slice section names the code it starts from, by file and line, as read on main on 2026-10-12.

## Is this page for you?

For: a worker who builds or reviews a slice of the mux file viewer, the open router, or the image layer. Not for: clicks on fno's own pseudo links (`@handle`, mail ids, a sender). `crates/fno/src/ui/client/open_link.rs` routes those. Not for: the keys a user can rebind. `docs/mux-keys.md` covers those.

## 1. Links and paths in pane text

This part has shipped. OSC 8 hyperlinks win over text matching in `Pane::link_span` (`crates/fno/src/mux/vt.rs`). Plain `http(s)` URLs come from `find_urls` (`crates/fno/src/ui/link.rs`). Bare paths come from `find_paths` in the same file. The matcher resolves each path candidate against the pane cwd. If the path does not exist on disk, it gets no link. So a prose word dies at the stat and not at the scan. A `path:line` tail keeps the line.

Image references have their own resolver, `crates/fno/src/mux/server/image_refs.rs`. It links these forms to PNG, JPEG, GIF and WebP files on this machine:

| Form | How it resolves |
|---|---|
| `file://` hyperlink | percent-decoded. The host is empty, `localhost` or this machine. |
| absolute, `~/` or relative path | against the pane cwd. |
| bare file name | against the pane cwd, for these image types only. |
| path with spaces | the longest existing path, up to 8 words back from the extension. |
| hard-wrapped path | up to 2 more rows, when the row above reaches the content edge. |
| `[Image #N]`, `[Image N]` | through the pane's agent session (see below). |

The press does one stat for each candidate and no read. The release reads the first bytes off the core loop. If the extension and the bytes do not both name an image, nothing opens. A hyperlink to any other `file://` target still links nothing.

A click on an image reference is the mux's, also in a pane whose app owns the mouse. The app sees neither the press nor the release. A drag replays the press, so a text selection starts whole. Hover underlines the same cells. Other text reaches the app as before.

`crates/fno/src/mux/server/pasted_images.rs` resolves a placeholder. The session comes from fno's own records and never from pane text. The row's text picks one turn in that session. If no turn or two turns match, nothing opens. For Claude's newest use of a number, the stored file answers. Before the message is sent, it answers only in the draft that holds the cursor. For an older use, the transcript answers. Codex and OpenCode images open after the message is sent. A transcript image is kept at `mux/images/<session>/<hash>.<ext>` in the state root. The mux never reads the clipboard. The viewer titles a pasted image `Image #N`. The server sends that number in an internal `fno-image:` URI, which no gate on pane bytes accepts.

A bare name outside the pane cwd does not link. An image the agent read without printing a name has nothing to link. A Codex turn in a compressed rollout does not resolve. A portal onto another machine links no image. A pane in Claude's agent view has no one session, so its placeholders do not link. If Claude uses a custom `CLAUDE_CODE_TMPDIR`, the mux server needs the same value to find its store. Panes show no thumbnail. Images that a program prints as escape bytes do not draw.

A path becomes an internal `fno-file:` URI (`FILE_SCHEME`, `crates/fno/src/ui/link.rs`) that carries the canonical absolute path. `file_uri_parts` parses it strictly: absolute, with no control characters. Only an image path can hold a space. The server sends only a URI that passes `is_openable` or `is_file_uri` (`crates/fno/src/mux/server/open_link.rs`). `OPENABLE_SCHEMES` stays at `http://` and `https://`, so a pane can never make the platform opener run a scheme fno did not build.

The client routes every clicked URI in `route` (`crates/fno/src/ui/client/open_link.rs:29`). Today `Route::File` calls `open_fno_path` and drops the line (`crates/fno/src/ui/client/open_link.rs:83`). The open router in section 6 replaces that one call. Nothing else in detection changes.

## 2. The viewer

The viewer is a client surface. The server never sees it, and it never becomes a pane. It paints into the client `Frame` the way the other overlays do, so two attached clients can each show a different file.

`mux.viewer` picks the shape: `panel` (the default) or `modal`.

- `panel` docks at the right edge and takes its columns from the panes, as the feed panel does. The width is a percent of the terminal (40 by default). `View::viewer_panel_w` in `crates/fno/src/ui/client/file_viewer.rs` reads it, and `content_dims` subtracts it, so the server resizes the panes to fit. The width lasts for the client session and is not saved. The viewer and the feed share the right edge. While the viewer holds it, `feed_panel_w` reads 0. Closing the viewer gives the edge back to the feed with its state intact. A terminal too narrow for a 24-column panel shows the viewer as a modal.
- `modal` is a centered box, 80% of the content area in each direction. Both shapes paint one framed block through `chrome::frame`. The esc chip, the footer's `esc close` words and the scroll bar come from that shared chrome. The chip and the footer use the terminal's default text color, so they read on dark and light.

The viewer opens focused, because a click asked for it. A modal always holds the keyboard. A click on a pane takes the keyboard from a panel. A click inside the panel gives it back. While it has focus it takes these keys, with no prefix:

| Key | Action |
|---|---|
| Esc, `q` | close |
| `-`, `+` (or `=`) | narrow or widen the panel by 5% of the terminal width, between 20% and 80% |
| `j`, `k`, arrows, mouse wheel | scroll |
| space, `b`, PgDn, PgUp | scroll a page |
| `g`, `G` | jump to the top or the end |
| `o` | hand the file to the platform opener |
| `n`, `p` | next or previous page (PDF only, section 4) |

Prefix+`<` and prefix+`>` were the first pick for resize. Those keys already move a tab (`move-tab-left` and `move-tab-right`, `crates/fno/src/ui/keys.rs:1207` and `:1214`). Keys local to a focused viewer avoid the clash and need no new prefix action. The close chip works with no extra code: the painter records it, and `esc_close::tap` (`crates/fno/src/ui/client/esc_close.rs`) presses Esc through the normal key chain. An unfocused panel takes no keys, so a tap on its chip closes it directly.

The first viewer slice shows text only. It reads the file off the UI loop, the way `open_link::start` already uses `spawn_blocking`. It caps the read at 1 MiB and says so in the header. It numbers each line and wraps a long line without losing its indent. If the URI carries a `:line`, the viewer scrolls to that line and marks it. It replaces every control character with a dot, so file bytes never reach the terminal as an escape sequence. For a binary file it shows "no preview" with the `o` hint.

The viewer code is in `crates/fno/src/ui/client/file_viewer.rs`. `crates/fno/src/ui/client.rs` is shrink-only under `scripts/ci/check-file-budget.sh`. The `link_rx` arm that used to build the notice inline now calls `open_link::land`, which paid for the few lines the viewer adds there.

## 3. Images

Use `ratatui-image` (11.1.0, MIT) with default features off. It encodes the kitty graphics protocol, iTerm2 inline images and sixel, and it has a half-block fallback. Its `ratatui ^0.30.1` dependency matches the split crates this crate already uses (`ratatui-core` 0.1 and `ratatui-widgets` 0.3, `crates/fno/Cargo.toml:40`). Its MSRV is 1.86. Default features off keeps out its `crossterm` feature and the `chafa-dyn` library. Enable only the `image` decoders the viewer needs (png, jpeg, gif, webp).

A frame cell holds one `char` (`Cell` in `crates/fno/src/mux/proto.rs`). Kitty needs a placeholder char plus combining marks in every cell. iTerm2 and sixel put kilobytes of escape bytes in one cell. None of that fits, so those three draw as a second layer. `crates/fno/src/ui/client/image_layer.rs` owns it:

1. `image_layer::render` draws the `ratatui-image` widget into a scratch `Buffer` the size of the body rect. For kitty, iTerm2 and sixel it turns that buffer into terminal bytes positioned at the rect. The viewer caches the result per rect, so a frame at the same size never encodes again.
2. A painter (the viewer, the question page or a pane thumbnail) fills its rect with `HOLE` cells (a Unicode noncharacter) and stages a placement. Every compose clears the staged list first, so a frame carries only what it painted.
3. `Compositor::draw_to` (`crates/fno/src/ui/client/compositor.rs`) does its row diff. A row that crosses an intact rect jumps the cursor past it, so text never overwrites an image. A `HOLE` cell prints as a space and never reaches the terminal.
4. After the rows, the compositor blanks each new rect and writes its bytes. It writes each image once, and again only after a full redraw or when that image changes.
5. When a painter stops staging an image, or a later layer paints over any cell of its rect, that image alone retires. Every row it covered redraws, even rows whose cells did not change. Kitty also gets a delete by the image's own id (`a=d,d=I,i=<id>`), so the other images stay and are not sent again. An id the bytes do not show falls back to deleting every image (`d=A`) and re-sending the rest.

Half-blocks are plain `▀` cells with a foreground and a background color. They blit into the frame through `ratatui_blit` and need no layer, so the snapshot renderer shows them too.

The client picks the protocol once, in `stdin_reader::spawn`, before the reader thread owns stdin. The crate's query reads the terminal's reply from stdin. After that point the reply goes to a pane. The query keeps the crate's 2 s bound. It ends on a status reply every terminal sends, so the bound costs nothing on a terminal that answers. On a timeout the crate's query thread stays blocked on stdin, then restores cooked mode, so a short bound is unsafe. With no reply, the crate falls back to env hints for iTerm2 and WezTerm, then half-blocks. `FNO_MUX_IMAGE_PROTOCOL` forces a protocol. With no tty, the client uses half-blocks and sends no query.

The viewer reads PNG, JPEG, GIF and WebP by their first bytes, off the UI loop. It refuses a file over 32 MiB and an image over 8192 px on a side. It keeps a copy at most 2048 px on its long edge, so encode cost stays bounded. A GIF shows its first frame.

### Thumbnails in panes

An image a pane names shows as a thumbnail beside its reference. The server finds the references, because only it holds the pane cwd, the session and the OSC 8 target. The client places and paints them, because only it knows the terminal's protocol, cell size and what covers a cell.

1. `crates/fno/src/mux/server/image_spots.rs` scans each frame for rows that hold `[Image` or an image extension. Rows with none cost no lookup. A changed set of reference rows (with the two rows either side) is looked up off the core loop through the click's own resolver, `image_refs`, one lookup per pane at a time. Each verified reference rides the frame as `Frame.images` (v143): its first and last cell, the file's pixel size, the local path and a content key from path, size and mtime. At most 8 ride one frame, and no image bytes ever do.
2. Paths name this machine, so every reader that sends a frame elsewhere clears the field: `redact_frame` (shares), the web `forward` and the mux link reader. A remote portal's pane gets no spots, because its paths name another machine. Images stay on this machine until D3588 is answered.
3. `crates/fno/src/ui/client/pane_images.rs` draws a pane's thumbnails once its cells hold still for 300 ms. Text, a selection or the cursor moving retires them at once. Each looks below its reference, then to its right, within 12 rows, for a rect of blank default-background cells: at most 32x10 cells, at least 12x4, keeping the image's aspect. It never covers text, the cursor, a selection or another thumbnail. Decode and encode run on two threads at most, cached by content key and rect, 64 MiB in all.
4. With no rect free (D3586 a), a size chip such as `[image 1280x800]` or `[1280x800]` follows the reference in blank cells, else the reference is underlined alone. A hover on the reference previews the image over the text, and a click opens the viewer.
5. A click on a thumbnail or a chip goes to the server as a click on its reference's cell, so it opens through the same checks, and the pane's app sees no press or release. A drag that starts on a thumbnail is dropped.

| Client terminal | What the pane shows |
|---|---|
| kitty, iTerm2 or sixel | real pixels |
| no image protocol, color | half-block cells |
| no image protocol, `NO_COLOR` set | the size chip, never half-blocks |
| no free rect, any terminal | the size chip or the underline, and a preview on hover |
| web, share, ssh observer, remote portal | text only |

## 4. PDF

This part has shipped. Use `hayro` (0.8.0, Apache-2.0 OR MIT). It is pure Rust and needs no pdfium library. `pdfium-render` was rejected because it needs a pdfium library shipped beside the binary.

The viewer renders the current page off the UI loop to a pixmap and shows it through the image path in section 3. `n` and `p` change the page. The header shows the page number and the page count. The viewer keeps only the current page in memory.

`hayro` declares MSRV 1.92. This crate declares `rust-version = "1.89"` (`crates/fno/Cargo.toml:11`). CI builds on stable, so CI stays green. But the PDF slice must raise `rust-version` to 1.92 in the same PR. Then a user on an older compiler gets a clear refusal. The PR body also records how much the release binary grows.

On a terminal with only half-blocks, page text is hard to read. The page still shows its layout, and `o` hands the file to the outside opener.

## 5. Markdown

A `.md` file renders in the viewer through `md_lines` (`crates/fno/src/ui/client/backlog_md.rs:7`), the renderer the backlog detail pane already uses. No new parser and no new dependency: frontmatter folds to one line, and headings, lists, fenced code, tables and blockquotes take the backlog pane's styling. The doc renders at paint width, so a panel resize re-wraps the prose. A rendered doc has no source rows, so a `path:line` click on a markdown file does not highlight a line. With `mux.open_with = obsidian`, it still opens in Obsidian instead.

## 6. Outside handoff and the open router

`mux.open_with` picks where a clicked file goes: `inmux` (the default), `obsidian`, or `system`.

- `inmux` sends text, markdown, images and PDFs to the viewer. Other types go to `system`. Today the viewer shows text, source files, markdown, PNG, JPEG, GIF and WebP images, and PDF pages. Other files still go to `system`: other image formats, archives, media, office documents and directories. The list is `OUTSIDE_EXTS` and `viewable` in `crates/fno/src/ui/open_router.rs`. Each of those joins the viewer with its own slice. A file with no telling extension goes to the viewer, which says "no preview" for a binary.
- `obsidian` covers files under the vault root. For such a file the router builds an `obsidian://open` URI. It uses the existing builder `obsidian_open_uri` (`crates/fno/src/ui/link.rs:690`) and the root that `resolve_vault_root` gives (`crates/fno/src/ui/link.rs:681`). Move the vault-relative step out of `plan_link` (`crates/fno/src/ui/link.rs:625`) into one shared function. Then `plan_link` and the router call the same code. The URI opens through `open_fno_uri` (`crates/fno/src/ui/link.rs:719`). A file outside the vault, or `obsidian.enabled = false` (`ObsidianCfg`, `crates/fno/src/ui/digest_overlay.rs:1202`), falls back to `system`.
- `system` calls `open_fno_path` (`crates/fno/src/ui/link.rs:739`), the behavior today.

A click refuses the known launchable types and executable files (`can_run_code` in `crates/fno/src/ui/open_router.rs`). The known types are a fixed list of app bundle, installer, script and shortcut extensions. A type outside that list still reaches the platform opener. If an executable file is a PDF or a verified image, it still opens. The notice names a refused file.

The router is the one function that `Route::File` calls in `open_link::start`. It is pure: it takes the path, the line and the config and returns a target. Tests assert the target, and only the caller spawns. The client reads both keys with `config_str` (`crates/fno/src/ui/digest_overlay.rs:962`) and latches them at client start, like `mux.card_graph`.

Both keys live in the config schema that `fno config set` resolves against, `crates/fno/src/config/config_cli/model/fields.json`. The `mux` block holds their defaults (`open_with = "inmux"`, `viewer = "panel"`), and the key list names `mux.open_with` and `mux.viewer`. Without those rows, each config load warns about an unknown key, and `fno config set` refuses both keys. The router lives in `crates/fno/src/ui/open_router.rs`, and `link::vault_file_uri` is the shared vault-relative step. The client reads `mux.open_with` and `mux.viewer` on each click, on the blocking thread that loads the file.

## 7. Slices, in order

1. Clickable file paths in pane text. Shipped (section 1).
2. The open router with `mux.open_with` and `mux.viewer`, and obsidian URIs for vault files (section 6). It paints nothing, so it needs no screenshots. Shipped.
3. The viewer surface: panel or modal, the keys, and the text preview (section 2). Shipped.
4. Images through `ratatui-image`, drawn as a layer after the cell frame (section 3). Shipped.
5. PDF pages through `hayro` and the image path (section 4). Shipped.
6. Markdown in the viewer through `md_lines` (section 5). Shipped.
7. Thumbnails in panes for every image reference the resolver opens (section 3, Thumbnails in panes). This PR. Program-emitted images (kitty, iTerm2 and sixel bytes a pane program writes) are the next slice and do not draw yet.

Each slice is one PR. Every slice that paints puts before and after screenshots, dark and light, in the internal `fno/mux` folder and links them in the PR body.
