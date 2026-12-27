# fno-app skill limitations

## Known Limitations and Deferred Work

- When no fno-app binary answers the lookup, every door refuses and names the order it searched. The order is `shot --bin` (shot only), `FNO_APP_BIN`, a front-door sibling, then PATH. None of them builds anything, and producing a binary needs an explicit build go.
- The shot's demo world seeds the board graph alone. A frame with populated machine and usage rows waits on an envelope writer the demo rig owns today.
- Every command refuses with that reason on any host that is not macOS. The desktop app crate is macOS-only.
