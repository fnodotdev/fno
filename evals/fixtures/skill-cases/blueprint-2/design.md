---
status: design
---
# Uploads survive a short outage

## Findings

- An upload is cut into parts of 8 MiB (`store/parts.js:2`).
- A failed part is sent 3 times before the upload fails (`store/retry.js:3`).
- A part that fails for good cancels the whole upload (`store/upload.js:10`).

## Architecture

Outages last up to 20 seconds. Raise the count in `store/retry.js` from 3 to 6. Nothing else sends a part again.

## Acceptance Criteria

- Given an outage of 20 seconds, when a part is in flight, then the upload completes.
