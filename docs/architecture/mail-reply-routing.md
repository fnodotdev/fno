# `fno mail reply` routing

`reply` resolves the answered msg-id in two places, in order.

The durable bus comes FIRST. A directed message (to_kind `name`, `session`, or `node`) answers at its original sender. The caller never re-types the handle: `in_reply_to` correlates the thread. A `node`-addressed job message is answered at its sender too. The job address is the routing key on the way IN; the reply goes back to who sent it.

Any other target falls through to the thread-store reply.

If the id is not on the bus, this session's own TRANSCRIPT is searched next. That path is the common one, not a fallback for odd cases. A live-confirmed delivery writes no durable thread, so an id that arrived live is absent from the bus by design. `resolve_live_sender` recovers the sender from the injected `<fno_mail id=...>` envelope.

Only an id absent from BOTH is a hard error. An earlier revision of `reply --help` described the bus step alone, and two agents read that as proof the command could not answer live mail at all. The bus and the transcript are both first-class resolution surfaces; neither is a fallback for the other.

A sender recorded as `<user>:<host>/<name>` (or the older `<user>@<host>/<name>`) on another host answers at `<name>@<host>` through the relay. The reply rides the cross-host send path. No thread link: the bus row carries no `in_reply_to` across hosts. Every other id reaches the native reply command next. There, a plain name the bus last saw on another host relays too, the same choice a session-shaped send makes. Only a name or handle the bus never placed elsewhere keeps its original argv and exit code.

The Messages tab groups replies by `in_reply_to` into a one-level side thread. A cross-host reply stays in the main column, because its store row carries no `in_reply_to`.
