// npm run demo:approval             open the address it prints and answer
// npm run demo:approval -- --auto   answers by itself
//
// Both sides of a signed approval on one computer (decision 0040): the network
// in one folder, the approver in another with a key of their own. They share
// nothing; a courier copies the files between them, as a synced folder or rsync
// would between two computers (README.md has the commands for that).
import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import readline from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const here = fileURLToPath(new URL('.', import.meta.url));
const engine = join(here, '../../rust-engine/target/release/neuron-engine');
const auto = process.argv.includes('--auto');
const dir = mkdtempSync(join(tmpdir(), 'approval-'));
const network = join(dir, 'network');
const approver = join(dir, 'approver');
for (const side of [network, approver]) mkdirSync(join(side, 'asks'), { recursive: true });

// The approver makes a key and hands over its public half, once.
const made = spawnSync('ssh-keygen', ['-q', '-t', 'ed25519', '-N', '', '-C', '', '-f', join(approver, 'key')], { stdio: 'inherit' });
if (made.status !== 0) throw new Error('ssh-keygen is needed to make a key');
const ann = { id: 'ann', name: 'Ann', answers: ['maintainer'], keys: [readFileSync(join(approver, 'key.pub'), 'utf8').trim()] };
writeFileSync(join(network, 'grants.json'), JSON.stringify({ version: 0, people: [ann] }));

const start = (who, args, cwd, onLine) => {
  const child = spawn(engine, args, { cwd, stdio: ['ignore', 'pipe', 'pipe'] });
  for (const out of [child.stdout, child.stderr]) readline.createInterface({ input: out }).on('line', (l) => onLine(l, `${who.padEnd(8)}  `));
  return child;
};

const page = start('approver', ['desk', '--asks', 'asks', '--as', 'ann', '--key', 'key'], approver, (line, who) => {
  if (!line.startsWith('desk: http')) return;
  const url = line.slice('desk: '.length);
  if (auto) return answer(new URL(url));
  console.log(`${who}open this and answer:  ${url}`);
});
let published = false;
const run = start(
  'network',
  ['run', join(here, 'approval.network.json'), '--inputs', join(here, 'approval.inputs.jsonl'), '--grants', 'grants.json', '--asks', 'asks'],
  network,
  (line, who) => {
    published ||= line.startsWith('published: ');
    if (line.startsWith('desk ask: ')) console.log(`${who}asks, and waits`);
    else if (line.startsWith('desk refused: ')) console.log(`${who}refused an answer: ${JSON.parse(line.slice(14)).why}`);
    else if (line.startsWith('desk answer: ')) {
      const a = JSON.parse(line.slice(13));
      console.log(`${who}took ${a.by}'s signed answer: ${a.kind}${a.why ? ` (${a.why})` : ''}`);
    } else if (!line.startsWith('desk')) console.log(`${who}${line}`);
  },
);

// The courier. Questions and news go one way, answers the other.
const seen = new Map();
function carry(from, to, ends) {
  for (const name of readdirSync(from)) {
    if (name.startsWith('.') || !ends.some((e) => name.endsWith(e))) continue;
    const bytes = readFileSync(join(from, name), 'utf8');
    if (seen.get(name) === bytes) continue;
    seen.set(name, bytes);
    copyFileSync(join(from, name), join(to, name));
  }
}
const courier = () => {
  carry(join(network, 'asks'), join(approver, 'asks'), ['.ask.json', '.status.json']);
  carry(join(approver, 'asks'), join(network, 'asks'), ['.answer.json', '.answer.json.sig']);
};
const rounds = setInterval(courier, 300);

/** What the page does when its Approve is clicked. */
async function answer(url) {
  const headers = { 'x-desk-token': url.searchParams.get('token'), origin: url.origin };
  for (;;) {
    const { items } = await (await fetch(`${url.origin}/state`, { headers })).json();
    if (items.length) {
      const body = JSON.stringify({ item: items[0].id, kind: 'approve', why: 'read it twice' });
      const r = await fetch(`${url.origin}/answer`, { method: 'POST', headers, body });
      console.log(`approver  approves "${items[0].title}": ${r.ok ? 'signed and sent' : await r.text()}`);
      return;
    }
    await sleep(200);
  }
}

const finish = (code) => {
  clearInterval(rounds);
  page.kill();
  process.exit(code);
};
process.on('SIGINT', () => {
  run.kill();
  rmSync(dir, { recursive: true, force: true });
  finish(130);
});
run.on('close', async (code) => {
  courier();
  const asks = join(network, 'asks');
  const answered = readdirSync(asks).find((f) => f.endsWith('.answer.json'));
  if (answered && existsSync(join(asks, `${answered}.sig`))) {
    const ask = `${answered.split('.')[0]}.ask.json`;
    const v = spawnSync(engine, ['approval', 'verify', join(asks, ask), join(asks, answered), '--grants', join(network, 'grants.json')], { encoding: 'utf8' });
    console.log(`\nAnyone with the grants can check it later:\n${v.stdout || v.stderr}`);
  }
  if (auto && !published) code = 1;
  if (!auto) await sleep(3000); // the page hears that its answer was taken
  rmSync(dir, { recursive: true, force: true });
  finish(code ?? 1);
});
