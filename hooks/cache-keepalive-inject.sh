#!/usr/bin/env bash
# fno hook: SessionStart - cache keepalive inject (tombstone)
# Retired: the cache-keepalive skill was cut for zero use.
# This stub exits 0, so a session that cached the old registration keeps a
# working shell. Delete it one release after the registration left hooks.json
# (the shim tombstone rule, docs/architecture/multi-cli-hooks.md).
exit 0
