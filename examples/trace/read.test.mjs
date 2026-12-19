// node --test examples/trace/read.test.mjs
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { replay } from './replay.mjs';
import { readStream, readTrace } from './read.mjs';

const root = join(fileURLToPath(import.meta.url), '../../..');
const engine = process.env.NEURON_ENGINE ?? join(root, 'rust-engine/target/release/neuron-engine');

test('a .gz trace and stream read as the plain ones do, and replay', () => {
  const dir = mkdtempSync(join(tmpdir(), 'trace-read-'));
  const net = join(root, 'spec/examples/notify.network.json');
  const inputs = join(root, 'spec/examples/notify.inputs.jsonl');
  const run = (t, s) => execFileSync(engine, ['run', net, '--inputs', inputs, '--trace', join(dir, t), '--stream', join(dir, s)], { stdio: 'ignore' });
  run('a.json', 'a.jsonl');
  run('b.json.gz', 'b.jsonl.gz');
  assert.equal(readFileSync(join(dir, 'b.json.gz'))[0], 0x1f);
  const [plain, gz] = [readTrace(join(dir, 'a.json')), readTrace(join(dir, 'b.json.gz'))];
  assert.equal(gz.events.length, plain.events.length);
  assert.deepEqual(Object.keys(replay(gz).neurons).sort(), Object.keys(replay(plain).neurons).sort());
  assert.equal(readStream(join(dir, 'b.jsonl.gz')).length, readStream(join(dir, 'a.jsonl')).length);
  // A stream cut off: every whole line before the cut.
  const bytes = readFileSync(join(dir, 'b.jsonl.gz'));
  writeFileSync(join(dir, 'cut.jsonl.gz'), bytes.subarray(0, bytes.length - 20));
  const cut = readStream(join(dir, 'cut.jsonl.gz'));
  assert.ok(cut.length >= 1 && cut.length <= readStream(join(dir, 'a.jsonl')).length);
});

test('a 1.0 trace of the committed recordings reads', () => {
  const trace = readTrace(join(root, 'traces/alerts.json'));
  assert.ok(replay(trace).t > 0);
});
