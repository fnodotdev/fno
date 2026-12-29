# How-to: send an async message to a peer agent with `fno mail send`

`fno mail send <session-id> "<message>"` is the async sibling of `ask`.
It attempts a live inject first and falls back to a durable envelope only when that misses, returning without waiting for a reply.

A live delivery writes nothing to the bus. A durable one is the recovery copy, not delivery. So read the receipt, not the exit code: a live state such as `accepted-new-turn`, or `queued (durable)`.

`queued (durable)` means the live inject was not CONFIRMED, which is not proof it failed: a busy recipient can record the turn past the confirm budget and receive it anyway, so `peek` before re-sending.
Unlike `ask`, it does not require a registry row - it resolves a live session across the registry, the daemon roster, and disk - but a name that resolves to nothing exits 16 with a "spawn it first" hint (Locked Decision 1 from the cross-agent bus epic: ask and send never create peers).

Only a terminal success receipt or independent evidence in the recipient transcript proves that a send occurred.
The hosted transcript envelope carries the same message ID reserved for a possible durable fallback even though a confirmed live delivery writes no bus record.
A timeout, interruption, or command that returns no receipt is not coordination and must not be reported as such.

Use this guide when a script or LLM session needs to hand off work to a peer without waiting for the response, or when the recipient may be offline and you want the message to land in their inbox for pickup at next turn-start.

## Prerequisites

- `fno` CLI installed. The compiled `fno-agent` binary sits on `$PATH` for daemon-delivered rows (footnote and muse thread rows).
- The target agent already registered via `fno agent spawn --name <n> --harness <h> "<prompt>"` - see [fno-agent-spawn.md](fno-agent-spawn.md).

## Basic send

```bash
fno mail send 6bf63c59 "run the failing tests and open a PR"
```

On success, stdout is exactly one line and the command exits 0:

```
msg-3a7f1c2e accepted-new-turn
```

or

```
msg-3a7f1c2e queued (durable) [not-confirmed]
```

The bracketed reason on a durable line is the live lane's own cause. A claude row with no pane ref is always tried live, and the daemon roster decides. A refusal from that roster reads `not-injectable`. A codex thread is always tried live too, however long it was quiet. When the transcript veto skips a pane row or another harness, the reason reads `transcript-stalled` or `transcript-done`. `worker-stopped` means that someone stopped the codex worker. `thread-not-reopened` means that its recorded limits did not come back. Both start no turn, and the receipt names the command that opens the worker again. `loops-paused` means that a pause holds the recipient. Only automatic notices wait for it, and mail from a person or a lead goes through. One token is the exception. `agent-lock-timeout` means another command on the same agent held the per-agent lock past the wait. `send`, `ask`, `spawn`, `stop` and `rm` all take that flock. So the holder can be a peer sender, or the `stop` that just killed the recipient. No live attempt was made. The token says nothing about the recipient in either direction. Run `fno agent session peek <name>` before you act on it. Withdraw the queued copy before you re-send, or the recipient gets it twice.

A live receipt names the state the send reached (`injected`, `parked`, `accepted-new-turn`, `accepted-steer` or `failed`). The `fno agent internal mail inject` command types the envelope, submits a wire-level CR, and reads the recipient's own turn record for the envelope id. Only that record makes a state `accepted-*`. The full table is in [pane transport](../architecture/pane-transport.md#receipt-vocabulary).

`queued (durable)` means the message is in the recipient's inbox store, waiting for their next drain. A live receipt exits 0. A `queued (durable)` send exits 0 or 14, as the failure table says.
The `msg-<8hex>` id is stable and appears in the live `<fno_mail>` envelope, but it exists in the bus log only for a `queued (durable)` send.
Bus-log reply lookup therefore applies only to durable delivery; hosted delivery is independently evidenced by the recipient transcript.

A `parked` receipt means the recipient harness is holding the submitted turn in its own busy queue until a turn boundary. The mux sideline shows that queue on the recipient's row: a count with the oldest wait named when its stamp is known, for example `[3 queued]` or `[1 queued, oldest 12m]`. Both drop the moment the harness records the releases.
A target-loop session can run hours between boundaries, so a parked answer to its own question reaches it late; the questions lane is the surface where that latency is ruled on, not the general mail lane.

## Flags

| Flag | Short | Default | Purpose |
|---|---|---|---|
| `--provider` | `-p` | (none) | Optional provider hint. Must match the registered provider if given; mismatch is exit 2. |
| `--cwd` | `-c` | `$PWD` | Working directory context stamped in the dispatch context envelope. |
| `--from-name` | | `footnote` | Identity advertised in the on-the-wire container. Must be XML-attribute-safe (no `"`, `<`, `>`, `&`; max 128 chars). |

## Identify yourself to the recipient

```bash
fno mail send 0aa11bb2 "review my PR diff" --from-name "orchestrator-alpha"
```

The recipient sees the body inside the `<fno_mail from="..."[ harness="..."][ from_rank="..."][ to="..."][ to_rank="..."][ id="..."]>` envelope. When one is proven, `from` holds the sender's full session id. The framing marks the sender as a peer, not the operator. The receiving model responds in a directed style rather than treating the injection as a user interrupt. See [docs/architecture/mail-live-inject.md](../architecture/mail-live-inject.md) for the envelope and delivery model.

## Live-inject-first semantics

The order is reversed from the old durable-first design: `send` attempts LIVE delivery first and writes the durable bus ONLY when the recipient is not live-reachable or the live inject does not confirm. A confirmed live (`hosted`) delivery is self-recording in the transcripts and is NOT also queued, so the durable bus is the fallback tier (the offline pending-queue), not a peer to the live path. If live delivery fails for any reason (daemon unreachable, injection gate not passed, not confirmed), the durable copy is written then. The stdout line reflects the actual outcome; `queued (durable)` is a success state, not an error. A busy recipient whose injected turn is queued past the confirm budget can receive both the live inject and the durable copy (a bounded duplicate; see the architecture doc).

When live delivery demotes to durable, a notice goes to stderr:

```
live delivery failed for 'backend-worker'; message queued durable (msg-3a7f1c2e)
```

The process still exits 0.

## Delivery tiers

Send resolves delivery in order:

**claude peers.** Delivery goes through the provider socket path (MCP-channel probe first with a 0.25 s timeout, then the messaging socket). This is fire-and-forget - no reply wait. The daemon never writes to the terminal of a Claude peer. Its `agent.deliver` call answers `delivered: false, reason: "claude-routes-via-socket"`, and the client delivers over the socket.

**codex peers.** Live delivery rides the codex lanes in order. A pane row takes the pane lane. A thread row takes the thread lane on the shared `codex app-server daemon`. When no lane delivers, the message goes durable with a stderr notice - no exception raised, no nonzero exit.

**gemini rows.** No live lane delivers to it, so the send goes durable. A one-shot gemini job runs one prompt and exits. A Gemini session with the fno hooks reads that queue at its next start. Pass new work to gemini in a fresh one-shot spawn prompt.

**footnote and muse thread rows.** The client calls the daemon's `agent.deliver` RPC over the Unix supervisor socket. When the daemon is unreachable, the message goes durable with a stderr notice - no exception raised, no nonzero exit.

**Everything else** (offline peer, no lane delivered). The message stays in the durable inbox store. The recipient picks it up at their next drain or turn-start.

## Failure modes

| Condition | Exit | Stderr |
|---|---|---|
| Body exceeds 1 MiB | 2 | `message body exceeds maximum size (1 MiB); got N bytes` |
| Name/message/from-name fails validation | 2 | validation message |
| Unknown agent | 16 | `unknown agent '<name>'; spawn it first: fno agent spawn --name <n> --harness <harness>` |
| Provider mismatch | 2 | mismatch description |
| Registry read error | 12 | `registry read failed: ...` |
| Lock timeout, and the holder released inside the grace window | 0 | `live delivery deferred for '<name>': lock was busy for Ns (was held by pid P since T)`; stdout says `queued (durable) [agent-lock-timeout]`. Past tense on purpose: reaching this line proves the holder let go, because the grace acquire only wins once it does. |
| Lock timeout, and the holder never releases | 11 | `timed out waiting for agent '<name>' lock (timeout=Ns + Gs queue grace) ...; recipient identity could not be verified, so no durable envelope was written; retry the send` |
| Lock timeout, and the row carries no full harness session id | 11 | `live delivery to '<name>' was not attempted ... it has no durable address; no durable envelope was written; retry the send`. Hosted delivery is that row's only lane, so a retry can still deliver it. |
| Lock timeout, and the row is `bus-only` | 0 | no deferral notice; stdout says `queued (durable) ... [DND (bus-only): recipient polls the bus at each turn boundary]`. Its queue is the designed destination, not a miss. |
| Bus lock timeout before durable append | 12 | `bus lock timeout after 5s at <path>; no durable envelope was written` |
| Durable envelope write failed | 12 | `durable envelope write failed: ...` |
| Live delivery demoted | 0 | demotion notice on stderr; stdout says `queued (durable)` |
| The pane refused the write (`io-error`, `permission-denied`), and this session can reach the recipient | 14 | stdout says `FAILED on the live leg (...)`. Nothing was typed, and the queued copy stays. |
| This session cannot reach the recipient, and a later try could have landed the message | 14 | stdout says `NOT LANDED - nobody will deliver this`. The queued copy stays. The recipient sees it only when somebody starts its next turn. Do not wait for a reply. |
| The recipient started the sender, and the daemon delivers | 0 | stdout ends `[by the fno daemon]`. |
| The recipient started the sender, and the daemon still tries | 0 | stdout says `the fno daemon took it`. Do not send it again. |
| Post-delivery registry stamp timed out | 0 | delivery-success warning says not to retry; stdout keeps the live state word |
| Discovery alias lock timed out | unchanged | resolution falls back to canonical handles within its fixed budget |
| Autonomous relay could not fork or detach all standard streams after hop one | 0 | the optional continuation stops; stdout still prints the live state word |

The body cap (1 MiB) is enforced BEFORE any inbox store write, so a rejected oversized message leaves no partial record.

## The injection gate

<!-- docs-drift-ok -->
The per-provider injection gate guarded the daemon PTY-inject lane. That lane was deleted when agent panes moved to the mux, and its `fno agent gate` command went with it. There is no gate to probe or record.

## See also

- [fno-agent-spawn.md](fno-agent-spawn.md) - create the peer before sending
- [fno-agent-ask-followup.md](fno-agent-ask-followup.md) - synchronous ask (blocks for the reply)
- [docs/architecture/fno-agent-deliver-gate.md](../architecture/fno-agent-deliver-gate.md) - daemon RPC internals, injection gate schema, event kinds

## A worker mails the agent that started it

fno wakes the agent that started a worker when that worker sends it mail.

When the worker's own send cannot land, the fno daemon takes the message and starts a turn in the starter. It follows the starter's hold, open dialog and typing rules. It tries for up to 1 hour. When it stops, it writes a `failed` state for the message on the bus, with the reason.

One worker gets at most 6 such turns in its starter per hour. Over that, the send says `nobody will deliver this` and names the limit.

Mail to any other agent keeps the outcomes above.
