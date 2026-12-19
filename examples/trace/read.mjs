// Reads a trace file or a live stream the engine wrote (docs/TRACE.md): plain, or gzip-compressed (a `.gz` name
// at write time). A gzip file is known by its first two bytes, so a renamed one reads too. Separate from
// replay.mjs, which stays free of imports so it can be copied into a bundle.
//
//   readTrace(path)   the trace object of a `--trace` file
//   readStream(path)  the events of a `--stream` file; a stream cut mid-run gives every whole line before the cut
import { readFileSync } from 'node:fs';
import { constants, gunzipSync } from 'node:zlib';

function text(path) {
  const bytes = readFileSync(path);
  if (bytes[0] !== 0x1f || bytes[1] !== 0x8b) return bytes.toString('utf8');
  // Z_SYNC_FLUSH: a truncated member gives what it holds instead of an error.
  return gunzipSync(bytes, { finishFlush: constants.Z_SYNC_FLUSH }).toString('utf8');
}

export const readTrace = (path) => JSON.parse(text(path));

export function readStream(path) {
  const lines = text(path).split('\n');
  lines.pop(); // after the last newline: empty, or a line cut off
  return lines.map((line) => JSON.parse(line));
}
