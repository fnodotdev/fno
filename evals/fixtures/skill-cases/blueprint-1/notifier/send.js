// Deliver one notice to a user on one channel.
import { fold } from "./digest.js";
import { push } from "./transport.js";

export function send(user, channel, text, now) {
  if (channel === "email") {
    text = fold(user, text, now);
    if (text === null) return false;
  }
  push(user, channel, text);
  return true;
}
