# The remote gateway: a paired device opens a mux session

A device on your tailnet can watch this machine's mux sessions, read chat, read the fleet and read HQ. It connects to one address, `https://<tailnet-name>/gateway`. With an owner-confirmed `message` or `answer` grant, it can send mail or answer a question. Devices with the matching grant can also launch and stop workers, type into one pane and select a pane prompt option.

Four rulings govern this page. D2503 picks Noise IK, pairing by QR and the allow list. D2513 picks the tailnet and no relay. D2524 repeats the allow list. D4065 seats the commands at `fno config remote`. `fno inbox decisions` prints each one.

## Set it up

1. Run `fno config remote enable`. It checks Tailscale, installs the gateway as a launchd agent, routes `/gateway` to it and dials it once. A second run changes nothing on a healthy machine and repairs a broken one.
2. Run `fno config remote pair` in a terminal. It shows a QR and the same code as a URL. The code is a one-time secret that works for 10 minutes. The command needs a terminal on stdin and stdout and refuses an agent harness. `--grant` and `--scope` narrow what the device gets.
3. Keep `pair` open. Compare the six-digit code on the device with the code in the terminal. Read the capabilities and scopes. The device name is unverified. Answer `y` only for the device you intend to pair. Enter or `n` refuses the request. The command discards input typed before the prompt and prints the result after confirmation. No device or new grant is stored before confirmation.
4. When a device cannot connect, read `fno config remote status`. It names the broken step and the command that fixes it.

`fno config remote devices` lists each device with its live grant, its scope and its last contact. It marks unconfirmed records. Stored capabilities beyond the live grant do not appear as available. `fno config remote revoke <id>` ends that device's open sessions within 5 seconds and refuses its key for good. `fno config remote enable --off` removes the route and the launchd agent. Paired devices stay listed.

On Linux there is no launchd. Keep `fno mux serve --gateway` up with your init system, then run `enable` for the route.

A refused, cancelled or expired request grants nothing. A second device cannot take over a pending offer. The third reconnect from the first device closes the offer. Start `fno config remote pair` again to make a new offer.

The `terminal` capability permits arbitrary typing and can answer any prompt on screen. The confirmation prompt names this risk. A terminal link can exercise the other capabilities in practice. Grant it only to a device you trust with a shell.

## How it is built

The gateway is a client of the mux, never a second server. It runs as `fno mux serve --gateway` on `127.0.0.1:8726` and refuses any address that is not loopback before it opens a socket. `tailscale serve` carries the tailnet name's `/gateway` path to it and leaves every other route alone.

For a mux session, the gateway opens that session's own Unix socket and passes messages both ways. The server's version check, layouts and frame handling apply unchanged. The gateway holds no queue. A slow device slows the gateway's read, and the server then keeps only the newest frame per pane. The device always attaches at size 0x0, so it resizes no pane.

The code sits in `crates/fno/src/serve/gateway.rs` (the listener and the checks), `gateway_bridge.rs` (the mux session), `gateway_reads.rs` (the fleet and HQ) and `gateway_link.rs` (the device's end). The message types are in `crates/fno-proto/src/session_link.rs`. The store, grants and audit trail are in `crates/fno-agent/src/remote/`.

## The wire

The device opens a WebSocket. Each binary message holds one Noise message with a 4-byte little-endian length in front. The handshake and the framing inside it are the door's, described in [the remote door](remote-door.md#the-wire).

A gateway pairing handshake remains pending until the owner confirms. Both ends display a six-digit code derived from the completed Noise handshake. The gateway sends WebSocket pings during this wait and ends it by the offer expiry. Pending requests stay in the offer row, outside the paired-device list.

After confirmation, the device sends one hello:

```json
{"proto": 1, "build": "0.0.23", "target": {"Mux": {"session": "main", "first": {"Attach": {"proto": 139, "build": "0.0.23", "rows": 0, "cols": 0, "cwd": ""}}}}}
```

The target is one of four:

| Target | What follows |
|---|---|
| `Mux` | One mux message per frame, both ways. `first` is an `Attach` or a `ChatTail` |
| `"Daemon"` | One daemon request per frame. The door's allow list answers |
| `"Act"` | One typed message, answer, launch, stop or approval request per frame |
| `"Hq"` | Any frame asks for the HQ model, which carries `"writable": false` |

The gateway answers `{"Accepted": {...}}` or `{"Refused": {"reason": "..."}}`. A hello below the gateway's floor is refused with both versions named. A mux client below the mux floor gets the server's own refusal.

The pairing URL is `fno-remote://<tailnet-name>:443/gateway#<blob>`, with the same blob as the door's offer. The path tells a gateway offer from a door offer.

## Grants

A device record holds capabilities and scopes. The words for capabilities are `observe`, `answer`, `message`, `launch`, `terminal`, `approve` and `manage_devices`. `observe`, `message`, `answer`, `launch`, `terminal` and `approve` are active. Device management remains unavailable.

| Scope | Covers |
|---|---|
| `*` | The whole machine |
| `session:<name>` | One mux session, and chats that run in it |
| `project:<id or repo root>` | Chats that run in that project |
| `folder:<absolute path>` | Chats that run in that folder or below it |

A mux session can hold panes of many projects, so a project or folder scope does not cover one. The fleet and HQ span the machine, so only `*` covers them. A chat with no registry row is outside every narrow scope. A device scoped to one session gets that session's layout without the agents and backlog of the rest of the machine.

The gateway reads the store again on each message a device sends, and every 5 seconds while it only streams. A revoke or a narrower grant therefore reaches an open session.

A gateway record from before owner confirmation has no confirmation mark. If that record includes `observe`, its live grant keeps only `observe`. Otherwise, its live grant has no capabilities. Other stored capabilities do not become active. Pair the device again and confirm it to replace its grant. Until confirmation, an existing device keeps its current live grant.

A phone the old door paired holds no capability. It keeps the door's four reads, and the gateway refuses it. Pair it again to give it a grant. The door in turn refuses a gateway device whose scope is not `*`, because both listeners share one store.

The old door refuses any offer that carries a gateway grant. It leaves that offer available to the gateway. Door offers without a gateway grant keep their existing read-only pairing flow.

These checks do not protect against a process running as the same operating-system user. That process can edit the store or use local sockets.

## The audit trail

`~/.fno/agents/remote/audit.jsonl` gets one row for each offer, pairing, revoke, session open and refusal, from the gateway and the door alike. `enable` checks the gateway by dialing it with a key nobody paired, so each run leaves one refused `handshake` row from an unknown device. A row holds `ts`, `transport`, `device`, `action`, `capability`, `target`, `result` and `reason`. It never holds a key, a secret or what a device typed. At 8 MiB the file moves to `audit.jsonl.1`, over the one before it.

## The seven states

| State | Meaning |
|---|---|
| `disabled` | Nothing is installed |
| `starting` | The gateway is installed and has not reported yet |
| `needs_login` | This machine is signed out of Tailscale |
| `needs_tailnet_approval` | A tailnet admin has not approved this machine |
| `running` | A paired device can connect |
| `degraded` | The gateway runs and a device cannot reach it: no route, no HTTPS certificate or no tailnet name |
| `failed` | The gateway is not running, or Tailscale does not answer |

`status` reads all of this live and stores none of it. When `enable` finds an ntfy sink whose `view_base_url` still names this machine's old tailnet name, it rewrites the host to the live one. It refuses to write a loopback name, because that sends a phone to itself.

## Files

All of them sit under `~/.fno/agents/remote/`, a 0700 folder.

| File | What |
|---|---|
| `daemon.key` | The static key both listeners prove (0600) |
| `devices.json` | Paired devices, their grants and open offers (0600) |
| `devices.json.lock` | The lock every store and audit write takes |
| `audit.jsonl`, `audit.jsonl.1` | The audit trail (0600) |
| `gateway-status.json` | The gateway's report, rewritten every 60 seconds |
| `gateway.log` | The launchd agent's log: one line per session |
| `door-status.json`, `door.log` | The same two for the old door |

## Desktop client

The desktop app can watch a paired host through the gateway. Set up the host with `fno config remote enable`, then create an offer with `fno config remote pair`. Paste that link into Connect a host on the second Mac, compare the displayed code, and confirm on the host. The client verifies the TLS certificate for the tailnet name before it starts the Noise handshake.

The app keeps a distinct device key per pairing in a 0600 file at `~/Library/Application Support/fno-app/remote-hosts.json`. It reuses the gateway client and presents the connection to its layout and chat readers as a local socket pair. Terminal input and local-machine actions are disabled for remote rows. When the user selects a row or resizes the app window, the host's mux focus and pane sizes do not change.

Revoke with `fno config remote revoke <id>` on the host. The gateway closes the device's connections within 5 seconds. A revoked key stops client retries and needs a fresh pairing. See [Watch another Mac](../desktop-app.md#watch-another-mac) for the app steps.

## Device writes

Gateway protocol 2 adds the `"Act"` target and retains the version 1 compatibility floor for existing reads. Each frame carries `{"id":"request-1","act":{"Answer":{"item":"q-example","option":2}}}` or a `Message` with `harness`, `session` and `text` fields. A message is limited to 400 characters. The gateway sets its sender to `device-<id>`. The reply is `Done` with a `Delivered`, `Queued` or `Answered` receipt, `Refused` with a reason, or `Unknown`. Queued mail is durable and has not yet reached the worker.

The gateway reads the live grant for each request. Message scope follows the target chat registry row. Answer scope follows the asking session. A missing registry row requires `*`. An `answer` grant never permits a permission ask. A device answer records `sink: remote` and its device ID. It records a [trusted decision](authorized-merge.md#which-answers-prove-the-user), and never grants a merge, lifts a dispatch hold, retracts a ruling or supersedes one. The first answer stands. Later answers are superseded.

A request ID belongs to one device and one body. A retry replays its saved receipt. Reusing the ID with a changed body is refused. The private ledger records admission before running the door. If the process dies before it saves the receipt, the result is `Unknown` and the request does not run again. Finished entries expire after seven days. Unfinished entries do not expire. Revoke ends an idle session within five seconds. An act already inside its door finishes and is audited. Audit rows contain metadata, never the message or answer text.

## Remote writes

The `launch` capability starts a worker through the existing spawn gate and stops a worker through the existing stop door. A launch request contains only `folder`, `harness`, `model`, `effort`, `message` and `worktree`. It has no force, extra flags, permission mode or host override. The gateway resolves folder symlinks before it checks the scope. Stop names the harness and full session id of a live registry row.

On the act channel, `PaneAnswer` needs `approve`. It names the mux session, pane, prompt fingerprint and option number. The gateway reads the published prompt and selects its own keystroke bytes. The mux checks the fingerprint again before it writes. A stale prompt is refused.

`Approve` names a permission question and an option number. Only the published `deny` option reaches `ask <row> --answer deny`. A thread permission grant stays refused for every device, including a device with every capability. The ordinary `answer` sink continues to refuse every permission ask.

On a mux channel, a device with `terminal` sends `Link` with the pane number. The gateway supplies the pane identity and uses size 0x0. Input, mouse and scroll reach only that pane. A device must never resend terminal input after reconnecting. The audit records link start, end and input byte count, without keys.

Each act uses a device-scoped request id. Repeating the id and body replays the durable receipt. A started act with no known result returns `Unknown` and never runs again. The gateway reads the live device before every request. A revoke ends idle streams within 5 seconds. Keys already buffered by the mux can still land after revocation. An act already inside its door finishes and is audited.
