# fno-app changelog

Each `## <version>` section is the release note the app shows once, after it updates to that version. Write it for the person using the app.

## 0.0.1

- The diff view reads like git. Drag over line numbers, comment on the range, and send every comment to a worker as one message. Your comments last until the worker's pane confirms them, through a restart too.
- The mux chords for the selector, answers, decisions, feed, board, team and org now open the app's own view: the go-to palette, the Inbox or the command center, in place of a "no app action" notice.
- The app now checks for new releases in the background and downloads a signed build. When one is ready, a card offers Restart. After the restart, these notes show once.
- System notices now fold. Background-task blocks render as one quiet line you can click to expand, instead of raw tag text.
- Your message bubbles paint their raised background behind every line of a multi-line message, in dark and light.
