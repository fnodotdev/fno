// Send one part. The gateway owns the repeats since the move to the edge.
import settings from "../gateway.json" with { type: "json" };
export const ATTEMPTS = 1;

export async function sendPart(client, part) {
  return client.put(settings.url, part, { attempts: ATTEMPTS });
}
