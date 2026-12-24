// Hold back what a user would find noisy and fold it into the next notice.
const PER_HOUR = 3;
const HOUR = 3600;
const sent = new Map();
const held = new Map();

export function fold(user, text, now) {
  const recent = (sent.get(user) ?? []).filter((t) => now - t < HOUR);
  if (recent.length >= PER_HOUR) {
    held.set(user, [...(held.get(user) ?? []), text]);
    return null;
  }
  sent.set(user, [...recent, now]);
  const all = [...(held.get(user) ?? []), text];
  held.delete(user);
  return all.join("\n");
}
