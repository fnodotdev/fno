# Visual Log tap reader limitations

## Known Limitations and Deferred Work

- The probe reads one machine's registry. A reader row on another machine is invisible to a check that runs here.
- Freshness rides the registry's served last-activity age. A live reader idle past the 20 minute bound reads stale, and the repair is resume, never respawn.
- The beat still runs inside a Claude session, because only a session holds the artifact db tools. Nothing here moves that reading to Rust.
- The fleet machinery is per-machine. Taps written while every machine is off sit on the page until a machine with the reader returns.
- A refused board read escalates once per slug as a `Board unreadable:` note on the board's epic. A refused taps read names itself in the beat report only, because no epic owns the pages to note on. The reader is pinned to the makers account (D3385). When the config dir's login expires, the pin dies with it. The repair is an operator re-login that no session can perform. The lead's own beat read (D3482) is the backstop only while the lead's account can still read the page. On 2026-11-28 the reader's and the lead's reads refused together. A board whose lead never posts its `Review board:` note is not read either.
