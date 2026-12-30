// Look up and renew a signed-in session.
import { rows } from "./store.js";
import { digest } from "./tokens.js";

export function find(token, now) {
  const row = rows.get(digest(token));
  if (row === undefined) return null;
  if (row.expires <= now) return null;
  return row;
}

export function renew(token, now, ttl) {
  const row = find(token, now);
  if (row === null) return null;
  row.expires = now + ttl;
  return row;
}
