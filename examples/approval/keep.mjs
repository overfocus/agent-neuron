// node keep.mjs <folder> -- <program> [args...]
//
// Stands in front of a neuron's program and keeps its replies, so that a run
// started again gets the reply it had and not a new one (decision 0046). A
// person's signed answer is about one exact question; a model asked twice words
// it twice, and the answer would then fit neither.
//
// The same program with the same arguments and the same input gets the same
// reply, so give each run a folder of its own. Only a reply that ended well is
// kept. Never put it before an effect: it cannot know whether one that was cut
// off went through. The replies lie in the folder as they are, readable by you.
import { spawn } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { closeSync, fsyncSync, mkdirSync, openSync, readFileSync, renameSync, writeSync } from 'node:fs';
import { join } from 'node:path';
import { buffer } from 'node:stream/consumers';

const [folder, dashes, ...program] = process.argv.slice(2);
if (!folder || dashes !== '--' || !program.length) {
  console.error('usage: node keep.mjs <folder> -- <program> [args...]');
  process.exit(2);
}
const input = await buffer(process.stdin);
// The program's words end where JSON says, so no two pairs run together.
const name = createHash('sha256').update(JSON.stringify(program)).update('\n').update(input).digest('hex');
const file = join(folder, name);

const kept = (() => {
  try {
    return readFileSync(file);
  } catch (e) {
    if (e.code === 'ENOENT') return null;
    throw e;
  }
})();
if (kept) {
  process.stdout.write(kept);
} else {
  const child = spawn(program[0], program.slice(1), { stdio: ['pipe', 'pipe', 'inherit'] });
  child.on('error', (e) => {
    console.error(`${program[0]}: ${e.message}`);
    process.exit(127);
  });
  child.stdin.on('error', () => {}); // it may end without reading all of it
  child.stdin.end(input);
  const ended = new Promise((done) => child.on('close', (code) => done(code ?? 1)));
  const reply = await buffer(child.stdout);
  const code = await ended;
  if (code === 0) {
    // Whole and on the disk before anybody hears it: half a reply is never kept.
    mkdirSync(folder, { recursive: true, mode: 0o700 });
    const part = `${file}.${randomBytes(4).toString('hex')}.part`;
    const fd = openSync(part, 'wx', 0o600);
    for (let at = 0; at < reply.length; ) at += writeSync(fd, reply, at);
    fsyncSync(fd);
    closeSync(fd);
    renameSync(part, file);
  }
  process.exitCode = code;
  process.stdout.write(reply);
}
