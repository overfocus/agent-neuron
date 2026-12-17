// The page host (decision 0033) in Node: the engine as WebAssembly, three
// neurons whose programs are functions here. A clock ticks a counted entry of
// three `serve` workers; each answers the tick and names where its answer
// goes (`to`), and the ground's draw routes the ones that name none.
//
//   npm run demo:page        builds rust-engine/web (needs the wasm32-unknown-unknown target)
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { openPage } from '../../rust-engine/web/page.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const wasm = fs.readFileSync(path.join(HERE, '../../rust-engine/web/target/wasm32-unknown-unknown/release/agent_neuron_page.wasm'));

const network = {
  version: '0.14',
  name: 'page-demo',
  ground: { deposit: { on: 'place', add: 'add' }, evaporate: 0.5, select: true, base: 4, power: 2, seed: 7 },
  neurons: [
    { id: 'clock', source: true },
    { id: 'w', serve: ['worker'], count: 3 },
    { id: 'left', run: ['left'] },
    { id: 'right', run: ['right'] },
  ],
  links: [
    { from: 'clock', to: 'w', group: true },
    { from: 'w', to: 'left', group: true },
    { from: 'w', to: 'right', group: true },
  ],
};

const page = await openPage(wasm, network, {
  // Worker 0 always names `left`; the others name nothing and the ground draws.
  call(prog, input, t) {
    if (prog.startsWith('w-')) return { after: 5, reply: { answer: { by: prog, t }, ...(prog === 'w-0' ? { to: ['left'] } : {}) } };
    // A side lays on its own place: the more it is chosen, the more it is drawn.
    return { after: 20, reply: { answer: { place: prog, add: 1 } } };
  },
});

const went = { left: 0, right: 0 };
for (let tick = 0; tick < 40; tick++) {
  page.advance(tick * 100);
  page.inject({ source: 'clock', payload: { tick } });
}
page.advance(5000);
const events = page.events();
for (const e of events) if (e.type === 'signal' && /^w-/.test(e.from)) for (const x of e.to) went[x] += 1;
const ground = events.filter((e) => e.type === 'ground').length;
console.log(`${events.length} events by ${Math.round(page.now())} ms of the run: ${ground} ground writes`);
console.log(`the workers' answers went left ${went.left} times, right ${went.right}: w-0 always names left, each visit lays on its place, and the draw that routes the others follows the trail`);
