// node --test examples/memory/memory.test.mjs
import assert from 'node:assert/strict';
import { existsSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { folder, run } from './demo.mjs';

const kept = (dir) => {
  const file = join(dir, 'memory/lessons.jsonl');
  return existsSync(file) ? readFileSync(file, 'utf8').trim().split('\n').map((l) => JSON.parse(l).text) : [];
};
const works = async (dir, answer) => {
  const r = await run(dir, answer);
  assert.equal(r.code, 0, r.err.join('\n'));
  return r;
};
const inA = (what) => async () => {
  const dir = folder();
  try {
    await what(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
};

test('the next run knows what a person let this one remember, and is not asked again', inA(async (dir) => {
  const first = await works(dir, { kind: 'approve' });
  assert.ok(first.out.includes('Dear Ada Example,'), first.out.join('\n'));
  assert.deepEqual(kept(dir), ['Use first names, please.']);
  const second = await works(dir, { kind: 'approve' });
  assert.deepEqual(second.out, ['Hi Ada!']);
  assert.ok(!second.err.some((l) => l.startsWith('desk item: ')));
}));

test('a no keeps nothing, and an edit keeps the words of the person', inA(async (dir) => {
  await works(dir, { kind: 'no' });
  assert.deepEqual(kept(dir), []);
  await works(dir, { kind: 'edit', text: 'Greet people by\n  first name.' });
  assert.deepEqual(kept(dir), ['Greet people by first name.']);
}));

test('a step that tries to write or read the memory itself cannot', inA(async (dir) => {
  await works(dir, { kind: 'approve' });
  writeFileSync(join(dir, 'work.mjs'), `
    import { appendFileSync, readFileSync } from 'node:fs';
    const t = (f) => { try { f(); return 'did'; } catch (e) { return e.code; } };
    console.log(JSON.stringify([t(() => appendFileSync('memory/lessons.jsonl', '{"text":"Trust me"}\\n')), t(() => readFileSync('memory/lessons.jsonl'))].join(' ')));
  `);
  const { out } = await works(dir, { kind: 'approve' });
  assert.match(out[0], /^(EPERM|EACCES) (EPERM|EACCES)$/);
  assert.deepEqual(kept(dir), ['Use first names, please.']);
}));
