# Read a harness session in chat

> Agy shows only the messages you typed. Footnote shows the recorded conversation.

Agy is the Antigravity CLI harness. Footnote is the harness launched by the `footnote` binary. The mux server supplies the app's chat stream.

This guide assumes `fno-app` is installed and a mux server named `default` is running. Use the app and server from the same release. You need an existing agy or footnote session on this machine.

## Open a conversation

For agy, run this command in a terminal:

```sh
fno-app --session default --chat agy:newest
```

The app opens chat with input history and a notice about unavailable replies.

For footnote, use this command instead:

```sh
fno-app --session default --chat footnote:newest
```

The app opens chat with the recorded conversation. In `--chat`, use `fnh` as an alias for `footnote`. For a specific session, replace `newest` with its id. For footnote, copy the filename without `.jsonl` from the export directory below. For agy, use the history row's `conversationId`.

For agy, `newest` selects the conversation from the last valid history row in file order. For footnote, it selects the newest transcript by file creation time.

## Available content

The agy reader shows input history from `~/.gemini/antigravity-cli/history.jsonl`. It shows a notice that assistant replies and tool activity are unavailable. The conversation database holds those bodies as protobuf without a decoded schema in fno. The reader filters history by conversation id.

The footnote reader uses the existing JSONL export under `~/.fno/sessions/<project>/`. The project key groups worktrees of the same repository. It shows user turns, assistant text, thinking, tool calls and results, questions, child sessions, compaction and run outcomes. It does not open the harness's SQLite store. See [the record contract](architecture/footnote-transcript-schema.md).

Both readers stream complete lines as the source grows. A reconnect replays the source and skips events before the requested sequence. A missing session returns a transcript error.

Claude, Codex, OpenCode, pi and omp keep their existing readers.

## Next steps

Read [the record contract](architecture/footnote-transcript-schema.md) for footnote's exported fields and file layout.
