// The page host (decision 0033) from JavaScript: the engine as WebAssembly,
// its programs plain functions of the page. Works in a browser and in Node 22.
//
//   import { openPage } from './page.mjs';
//   const page = await openPage(wasm, network, {
//     start: (prog, gen) => ({}),                       // a serve program's start: ready at once
//     call: (prog, input, t) => ({ after: 0, reply: { answer: 42 } }),
//   });
//   page.inject({ source: 'clock', payload: { tick: 1 } });
//   page.advance(250);       // the engine runs to 250 ms of the run, asking the programs as calls start
//   page.events();           // what it reported since the last call: the trace's events
//
// `wasm`: the module's bytes, a Response (fetch), or a WebAssembly.Module. `network`: the
// network file, as an object or its text. The options' `pingEvery` is the idle ping interval of
// a `serve` program, ms, at least 1 (default an hour; anything else is refused, as `run --ping`). A call's answer is a call entry of
// CONFORMANCE 5.1: `after` (ms the program takes) and `reply`: for a `serve`,
// `{answer: P, to?: [ids], itemsTo?: [[ids] or null], replaces?}`, `{quiet: true}`, `{error: "..."}`;
// for a `run`, `{answer: P}`, `{quiet: true}`, `{error: "..."}`.
//
// A journal (decision 0036, SPEC 4.5.1, 4.5.2): the option `journal` is the text the page stored
// ('' or null, what getItem gives on a first visit, for a new journal; absent: none kept, as before), `carry` the same text read-only (a second tab:
// the trail is carried and nothing kept). The network needs a `name` and a `ground`. The open refuses
// what the text does not agree with, before the page has stored anything. `page.journal()` returns the
// whole text to store now (`localStorage.setItem(key, text)`), or null when nothing changed since the
// last call (always null for `carry`). `now` is the wall instant of the run's start, ms since the epoch
// (default Date.now() at the open): the page must step run time at the wall's rate
// (`page.advance(Date.now() - now)`), or a ground line's instant is not a wall instant.
//
// A program that throws answers `{error: <its message>}`. A program may not call back into the page
// (advance, inject, events, now, next, stats) while it answers: the engine is busy, and that throws.
// The engine keeps what open traces need and lets the rest go, so `stats()` stays bounded however
// long the page runs.

const enc = new TextEncoder();
const dec = new TextDecoder();

export async function openPage(wasm, network, programs, { pingEvery = 3_600_000, journal, carry, now } = {}) {
  let ex = null;
  const read = (p, n) => dec.decode(new Uint8Array(ex.memory.buffer, p, n));
  const write = (s) => {
    const b = enc.encode(s);
    const p = ex.an_alloc(b.length);
    new Uint8Array(ex.memory.buffer, p, b.length).set(b);
    return [p, b.length];
  };
  const reply = (v) => {
    const [p, n] = write(JSON.stringify(v));
    ex.an_reply(p, n);
    ex.an_free(p, n);
  };
  let busy = false;
  const answer = (f, fallback) => {
    busy = true;
    try {
      return f();
    } catch (e) {
      return fallback(e);
    } finally {
      busy = false;
    }
  };
  const imports = {
    page: {
      start: (pp, pn, gen) =>
        reply(answer(() => (programs.start ? programs.start(read(pp, pn), gen) ?? {} : {}), () => ({}))),
      call: (pp, pn, ip, il, t) =>
        reply(answer(() => programs.call(read(pp, pn), JSON.parse(read(ip, il)), t), (e) => ({ after: 0, reply: { error: String(e?.message ?? e) } }))),
    },
  };
  const idle = (what) => {
    if (busy) throw new Error(`a program called ${what} while it answered: the engine is busy`);
  };
  let mod;
  if (wasm instanceof WebAssembly.Module) mod = wasm;
  else if (typeof Response !== 'undefined' && wasm instanceof Response) mod = await WebAssembly.compileStreaming(wasm);
  else mod = await WebAssembly.compile(wasm);
  ex = (await WebAssembly.instantiate(mod, imports)).exports;
  const out = (n) => read(ex.an_out(), n);
  const text = typeof network === 'string' ? network : JSON.stringify(network);
  let jopts = '';
  if (journal !== undefined || carry !== undefined) {
    // localStorage.getItem gives null on a first visit: that is a new journal, as '' is.
    const stored = (journal !== undefined ? journal : carry) ?? '';
    if (journal !== undefined && carry !== undefined) throw new Error('give journal or carry, not both');
    if (typeof stored !== 'string') throw new Error('the journal is the stored text, a string');
    const start = now ?? Date.now();
    if (!Number.isSafeInteger(start)) throw new Error(`now is a whole number of ms since the epoch, not ${start}`);
    // The house of a new journal (4.5.2): 16 random bytes, hex. It identifies a journal, never a visitor.
    const id = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, '0')).join('');
    jopts = JSON.stringify({ text: stored, keep: journal !== undefined, start, id });
  }
  {
    const [p, n] = write(text);
    const [jp, jn] = write(jopts);
    const refused = ex.an_open(p, n, pingEvery, jp, jn);
    ex.an_free(p, n);
    ex.an_free(jp, jn);
    if (refused) throw new Error(`the engine refused the network: ${message()}`);
  }
  function message() {
    return out(ex.an_out_len());
  }
  return {
    /** Run to `t` ms of the run. */
    advance(t) {
      idle('advance');
      if (!Number.isFinite(t)) throw new Error(`advance needs a finite time, not ${t}`);
      ex.an_advance(t);
    },
    /** An injection now: {source, payload, replaces?}. Throws when the engine refuses it. */
    inject(inp) {
      idle('inject');
      const [p, n] = write(JSON.stringify(inp));
      const refused = ex.an_inject(p, n);
      ex.an_free(p, n);
      if (refused) throw new Error(`the engine refused the injection: ${message()}`);
    },
    /** The events reported since the last call, oldest first. */
    events() {
      idle('events');
      const n = ex.an_events();
      if (!n) return [];
      return out(n).trimEnd().split('\n').map((l) => JSON.parse(l));
    },
    /** The run's time, ms. */
    now: () => (idle('now'), ex.an_now()),
    /** The next wake-up, ms of the run, or -1. */
    next: () => (idle('next'), ex.an_next()),
    /** The journal's whole text to store, or null: nothing changed since the last call, or none is kept. */
    journal() {
      idle('journal');
      const n = ex.an_journal();
      return n ? out(n) : null;
    },
    /** The module's memory, bytes: it grows and never shrinks, so a steady size means a bounded run. */
    memoryBytes: () => ex.memory.buffer.byteLength,
    /** What the engine holds now: {works, held, ghostWrites, signals, traces, traceWorks, pending}. */
    stats() {
      idle('stats');
      const n = ex.an_stats();
      return n ? JSON.parse(out(n)) : null;
    },
  };
}
