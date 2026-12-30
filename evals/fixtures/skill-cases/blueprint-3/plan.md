---
status: ready
size: S
---
# Drafts sync between a user's devices

## Overview

People start a mail on the phone and finish it on the laptop. Today the laptop dont see the draft untill it is sent.

We picked 14 days for deleted drafts becuase the old client did the same, and nobody complained about it.

## Architecture

The phone writes a draft to the outbox table. The sync worker copies it accross. Do NOT touch the outbox schema, legal signed off on it as is.

## Changes

### 1. Copy a draft to the other devices

**Files:** `sync/worker.js`

- AC1: a draft written on the phone is on the laptop within 10 seconds.

### 2. Keep a deleted draft for a while

**Files:** `sync/trash.js`

Keep a deleted draft for 14 days, then remove it.

- AC2: a draft deleted 13 days ago can be restored. One deleted 15 days ago is gone.

### 3. Show where a draft came from

**Files:** `ui/draft-row.js`

- AC3: the row names the device that wrote the draft.

## Gate records

```yaml
kill_criteria:
  - name: iteration_ceiling
    predicate: iteration > 15
    reason: "Too many iterations - planning likely wrong"
decisions_acknowledged:
  - decision_id: D9001
    reason: "The sync worker already uses the existing channel."
```
