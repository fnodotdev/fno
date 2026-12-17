# Review seat limitations

## Known Limitations and Deferred Work

- The liveness probe reads this machine's registry. A seat row on another machine reads absent here, and the merge gate then lapses an owed review.
- The seat wakes on settle mail, but a headless row is one-shot. The seat therefore runs on the thread lane and keeps a 20 minute backstop beat for any owed PR the mail missed.
- The stamp names the model of the session that emitted. A subagent served a cheaper model by a routing defect still stamps the seat's model.
- The merge hold stays off by default until the user rules on D3982.
