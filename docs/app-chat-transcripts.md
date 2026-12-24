# Read a Footnote session in chat

Open a recorded Footnote conversation in the desktop app. You need fno-app and a running mux server from the same release.

Run: fno-app --session default --chat footnote:newest

Use fnh as an alias for footnote. Replace newest with a session id to select a specific conversation. The newest selector uses transcript file creation time.

The reader uses the existing JSONL export under ~/.fno/sessions/<project>/. It shows user turns, replies, thinking, tool calls and results, questions, child sessions, compaction and outcomes. Complete lines stream as the source grows.

Agy chat remains unsupported because fno cannot read its assistant replies yet.

See [the record contract](architecture/footnote-transcript-schema.md) for the exported fields and file layout.
