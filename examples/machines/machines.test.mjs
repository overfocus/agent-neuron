// node --test examples/machines/machines.test.mjs
// The machine is a second engine on this computer, in a copy of the folder: no Docker and no network.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const engine = process.env.NEURON_ENGINE ?? join(here, '../../rust-engine/target/release/neuron-engine');
const run = (...args) => spawnSync(engine, args, { cwd: here, encoding: 'utf8' });

test('each script is tried in both places, and the other place has its own files', () => {
  const dir = mkdtempSync(join(tmpdir(), 'machines-'));
  try {
    cpSync(here, join(dir, 'work'), { recursive: true });
    // Over there the good script is broken: the answer can only come from that folder.
    writeFileSync(join(dir, 'work/project/size.sh'), 'echo 13\n');
    const through = ['sh', '-c', 'cd work && exec "$0" peer --stdio', engine];
    writeFileSync(join(dir, 'peers.json'), JSON.stringify({ version: 0, peers: [{ name: 'box', through }], placement: { there: 'box' } }));
    const r = run('run', 'machines.network.json', '--inputs', 'machines.inputs.jsonl', '--peers', join(dir, 'peers.json'));
    assert.equal(r.status, 0, r.stderr);
    const system = spawnSync('uname', ['-s'], { encoding: 'utf8' }).stdout.trim();
    const said = r.stdout.trim().split('\n').sort();
    assert.equal(said.length, 2, r.stdout);
    assert.equal(said[0].includes('FAILS'), system !== 'Darwin', said[0]);
    assert.equal(said[1], `size.sh: ${system} FAILS (it said "13"), ${system} works`);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the peers files of the guide fit the network', () => {
  for (const peers of ['docker.peers.json', 'ssh.peers.json', 'started.peers.json']) {
    const r = run('check', 'machines.network.json', '--peers', peers);
    assert.equal(r.status, 0, r.stdout + r.stderr);
  }
});
