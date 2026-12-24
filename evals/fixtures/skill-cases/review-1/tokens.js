// A stored key never holds the token itself.
import { createHash } from "node:crypto";

export const digest = (token) => createHash("sha256").update(token).digest("hex");
