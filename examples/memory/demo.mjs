// npm run demo:memory             open the address it prints and answer
// npm run demo:memory -- --auto   answers by itself
//
// Two runs in a folder of their own. The second knows what you let the first one remember.
import { spawn } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import readline from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const engine = process.env.NEURON_ENGINE ?? join(here, '../../rust-engine/target/release/neuron-engine');

/** A copy of the example with an empty memory, and the file that says where Node is, for `--confine`. */
export function folder() {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'memory-')));
  cpSync(here, dir, { recursive: true, filter: (from) => from !== join(here, 'memory') });
  mkdirSync(join(dir, 'memory'));
  const node = realpathSync(process.execPath);
  // Homebrew's Node uses libraries that lie beside it.
  const brew = node.split('/Cellar/')[0];
  writeFileSync(join(dir, 'confine.json'), JSON.stringify({ version: 0, tools: [brew === node ? dirname(dirname(node)) : brew] }));
  return dir;
}

/** One confined run. `answer` is what the page's button sends, or nothing to leave it to whoever opens the page. */
export async function run(dir, answer, say = () => {}) {
  const child = spawn(engine, ['run', 'memory.network.json', '--inputs', 'memory.inputs.jsonl', '--confine', 'confine.json'], { cwd: dir, stdio: ['ignore', 'pipe', 'pipe'] });
  const out = [];
  const err = [];
  let page;
  readline.createInterface({ input: child.stdout }).on('line', (l) => {
    out.push(l);
    say(l);
  });
  readline.createInterface({ input: child.stderr }).on('line', (l) => {
    err.push(l);
    if (l.startsWith('desk: http')) page = new URL(l.slice(6));
    if (l.startsWith('desk item: ') && !answer) say(`open this and answer: ${page}`);
    if (l.startsWith('desk item: ') && answer) press(page, answer);
  });
  // With an answer ready, only a fault makes it wait.
  const late = answer && setTimeout(() => child.kill(), 30_000);
  const code = await new Promise((done) => child.on('close', done));
  clearTimeout(late);
  return { code, out, err };
}
async function press(page, answer) {
  const headers = { 'x-desk-token': page.searchParams.get('token'), origin: page.origin };
  for (;;) {
    const { items } = await (await fetch(`${page.origin}/state`, { headers })).json();
    const item = items.find((i) => i.status === 'waiting');
    if (item) return fetch(`${page.origin}/answer`, { method: 'POST', headers, body: JSON.stringify({ item: item.id, ...answer }) });
    await sleep(50);
  }
}

if (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const dir = folder();
  const answer = process.argv.includes('--auto') ? { kind: 'approve' } : undefined;
  let code = 0;
  for (const nth of ['first', 'second']) {
    console.log(`\nThe ${nth} run:`);
    const r = await run(dir, answer, (l) => console.log(`  ${l}`));
    if (r.code) console.log(r.err.join('\n'));
    code ||= r.code;
  }
  const file = join(dir, 'memory/lessons.jsonl');
  console.log(`\nThe memory:\n  ${existsSync(file) ? readFileSync(file, 'utf8').trim() : 'nothing'}`);
  rmSync(dir, { recursive: true, force: true });
  process.exit(code);
}
