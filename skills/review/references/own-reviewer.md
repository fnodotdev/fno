<!-- style-exception: this text moved here unchanged from the Review entry file. A rewrite in the same change would hide whether a loss came from the move or from new words. -->

# Your skill can be someone's ship gate

Open this to register a reviewer of your own for a project's ship gate.

A project registers its own reviewer under `[review.reviewer_registry.<name>]` in `config.toml` and then names it in `config.review.reviewers`, at which point the loop refuses `DonePRGreen` until that reviewer has attested at the current HEAD.
Two rungs are available to a third-party skill or plugin author, and the difference between them is what the gate is allowed to claim.

```toml
[review]
reviewers = ["/my-security-skill"]

[review.reviewer_registry.my-security-skill]
kind = "harness-skill"
requires = "skill"          # resolved against the harness's skill roots at init
invocation = "/my-security-skill"
asserts = "invocation"
```

**Rung one: emit no findings.** `asserts = "invocation"` proves your skill ran at the reviewed commit and claims nothing about its verdict.
That is a forcing function, not a review.
footnote does not parse skill output and will not pretend otherwise: a per-skill output contract it cannot enforce would fail by misreading a "PASS" and clearing a real gate.

The attestation itself is still emitted - "emit nothing" means your skill reports no *findings*, not that the gate clears by itself. Nothing witnesses an invocation implicitly. The `/target` session runs your `invocation` and then `bash skills/review/scripts/emit-attestation.sh <name> pass <context>` on the final HEAD, with your descriptor's declared `context` (enum `fresh|shared`) as emit positional 3, exactly as it does for `code-review` ([ship-and-promise.md](../../target/references/ship-and-promise.md)). That helper takes any reviewer name, which is why a registered reviewer needs no producer machinery of its own.

**Rung two: emit your findings.** Call `fno backlog note <id> "<finding>" --blocking` and the gate becomes real. Clear it after the fix with `fno backlog note --resolve <finding-id>`.
An unaddressed blocking finding holds the loop until someone resolves it, independently of any attestation, and it needs no new footnote machinery on your side.

`requires = "skill"` is checked at `fno do target init`: a skill that resolves on none of the harness's skill roots refuses there, naming the roots searched, rather than wedging the stop gate after the work is done.
When the probe cannot answer - a harness footnote does not know, an unreadable root, a `plugin:skill` qualified name whose cache layout footnote does not read - it resolves `unverifiable` and proceeds with one note, because refusing a session over a reviewer that is actually installed is the worse failure.

The target side of this door, for a person who reads target first, is [own-skills.md](../../target/references/own-skills.md).

A registered reviewer never enters `BUILTIN_REVIEWERS`. The two lists join at lookup time, and a built-in wins a name collision, so no project can redefine `sigma` into something weaker.

For a guardrail that has an exit code, skip all of this and use a probe: top-level `done_probes` in `config.toml` is run by loop-check itself (60s each, cap 3 per source) and is the strongest rung available, because footnote verifies it rather than witnessing it.
Both the project's list and any a plan declares must pass; a plan can add probes and can never silence the project's.
A probe is an *observation* - one that mutates the repo races the session's own edits.
