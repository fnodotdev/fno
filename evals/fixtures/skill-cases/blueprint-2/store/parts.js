// Cut a file into parts.
export const PART_BYTES = 8 * 1024 * 1024;

export function* parts(file) {
  for (let at = 0; at < file.size; at += PART_BYTES) yield file.slice(at, at + PART_BYTES);
}
