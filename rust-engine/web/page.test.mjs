// The page host's journal (decision 0036) from Node: `node --test rust-engine/web/page.test.mjs`
// after `npm run engine:page` (that is `npm run engine:page:test`).
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { openPage } from './page.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const wasm = fs.readFileSync(path.join(HERE, 'target/wasm32-unknown-unknown/release/agent_neuron_page.wasm'));
const DAY = 86_400_000;

const network = {
  version: '0.14',
  name: 'vault-test',
  ground: { deposit: { on: 'place', add: 'add' }, evaporate: 0.00001, select: true },
  neurons: [
    { id: 'ask', source: true },
    { id: 'v', run: ['vault'] },
  ],
  links: [{ from: 'ask', to: 'v' }],
};
const programs = { call: () => ({ after: 1, reply: { answer: { place: 'vault-a/notes/tides.md', add: 4 } } }) };
const lines = (text) => text.trimEnd().split('\n').map((l) => JSON.parse(l));
const deposit = (page, t) => {
  page.advance(t);
  page.inject({ source: 'ask', payload: { q: 'tides' } });
  page.advance(t + 100);
};
const grounds = (page) => page.events().filter((e) => e.type === 'ground').map((e) => e.v);

test('no journal option: none kept, as before', async () => {
  const page = await openPage(wasm, network, programs);
  deposit(page, 0);
  assert.equal(page.journal(), null);
});

test('a new journal has a 32-hex house, the run line and one ground line at start + t', async () => {
  const start = 1_800_000_000_000;
  const page = await openPage(wasm, network, programs, { journal: '', now: start });
  deposit(page, 250);
  const got = lines(page.journal());
  assert.deepEqual(Object.keys(got[0]), ['k', 'v', 'id', 'net', 'evaporate']);
  assert.match(got[0].id, /^[0-9a-f]{32}$/);
  assert.equal(got[0].net, 'vault-test');
  assert.deepEqual(got[1], { k: 'run', start });
  assert.equal(got.length, 3);
  assert.equal(got[2].k, 'ground');
  assert.equal(got[2].place, 'vault-a/notes/tides.md');
  assert.ok(got[2].at >= start + 250 && got[2].at <= start + 400, `at ${got[2].at}`);
  assert.equal(page.journal(), null, 'nothing changed since the last call');
});

test('a reopen a day later carries the aged trail', async () => {
  const start = 1_800_000_000_000;
  const first = await openPage(wasm, network, programs, { journal: '', now: start });
  deposit(first, 0);
  const text = first.journal();
  const fresh = await openPage(wasm, network, programs, { journal: text, now: start + 1000 });
  deposit(fresh, 0);
  const [v1] = grounds(fresh);
  const old = lines(text).map((l) => (l.k === 'ground' ? { ...l, at: l.at - DAY } : l.k === 'run' ? { ...l, start: l.start - DAY } : l));
  const aged = await openPage(wasm, network, programs, { journal: old.map((l) => JSON.stringify(l)).join('\n') + '\n', now: start + 1000 });
  deposit(aged, 0);
  const [v2] = grounds(aged);
  assert.ok(v1 > 4 && v1 <= 8, `v1 ${v1}`);
  assert.ok(v2 > 4 && v2 < v1, `the aged trail ${v2} is below the fresh one ${v1}`);
  // compaction is at load: the carried line, then the new one
  assert.deepEqual(lines(fresh.journal()).map((l) => l.k), ['house', 'ground', 'run', 'ground']);
});

test('a refusal throws at the open and the stored text is untouched', async () => {
  const stored = JSON.stringify({ k: 'house', v: 1, id: 'x', net: 'another-name', evaporate: 0.00001 }) + '\n';
  const before = stored;
  await assert.rejects(openPage(wasm, network, programs, { journal: stored, now: 1 }), /another network name/);
  assert.equal(stored, before);
  await assert.rejects(openPage(wasm, network, programs, { journal: '{not json}\n{"k":"run"}\n', now: 1 }), /not JSON/);
  await assert.rejects(openPage(wasm, { ...network, ground: undefined }, programs, { journal: '', now: 1 }), /no ground/);
  await assert.rejects(openPage(wasm, network, programs, { journal: '', carry: '', now: 1 }), /not both/);
});

test('the second tab carries the trail and keeps nothing', async () => {
  const start = 1_800_000_000_000;
  const first = await openPage(wasm, network, programs, { journal: '', now: start });
  deposit(first, 0);
  const text = first.journal();
  const second = await openPage(wasm, network, programs, { carry: text, now: start + 1000 });
  deposit(second, 0);
  assert.ok(grounds(second)[0] > 4, 'it ranks by the carried trail');
  assert.equal(second.journal(), null);
});
