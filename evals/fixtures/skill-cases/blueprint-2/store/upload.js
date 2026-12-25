// Send every part of a file, in order.
import { parts } from "./parts.js";
import { sendPart } from "./retry.js";

export async function upload(client, file) {
  for (const part of parts(file)) {
    const answer = await sendPart(client, part);
    // One lost part makes the file useless, so stop at once.
    if (!answer.ok) {
      await client.cancel(file.id);
      return false;
    }
  }
  return true;
}
