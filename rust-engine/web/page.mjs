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
// network file, as an object or its text. A call's answer is a call entry of
// CONFORMANCE 5.1: `after` (ms the program takes) and `reply`: for a `serve`,
// `{answer: P, to?: [ids], replaces?}`, `{quiet: true}`, `{error: "..."}`;
// for a `run`, `{answer: P}`, `{quiet: true}`, `{error: "..."}`.

const enc = new TextEncoder();
const dec = new TextDecoder();

export async function openPage(wasm, network, programs, { pingEvery = 3_600_000 } = {}) {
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
  const imports = {
    page: {
      start: (pp, pn, gen) => reply(programs.start ? programs.start(read(pp, pn), gen) ?? {} : {}),
      call: (pp, pn, ip, il, t) => reply(programs.call(read(pp, pn), JSON.parse(read(ip, il)), t)),
    },
  };
  let mod;
  if (wasm instanceof WebAssembly.Module) mod = wasm;
  else if (typeof Response !== 'undefined' && wasm instanceof Response) mod = await WebAssembly.compileStreaming(wasm);
  else mod = await WebAssembly.compile(wasm);
  ex = (await WebAssembly.instantiate(mod, imports)).exports;
  const out = (n) => read(ex.an_out(), n);
  const text = typeof network === 'string' ? network : JSON.stringify(network);
  {
    const [p, n] = write(text);
    const refused = ex.an_open(p, n, pingEvery);
    ex.an_free(p, n);
    if (refused) throw new Error(`the engine refused the network: ${message()}`);
  }
  function message() {
    return out(ex.an_out_len());
  }
  return {
    /** Run to `t` ms of the run. */
    advance: (t) => ex.an_advance(t),
    /** An injection now: {source, payload, replaces?}. Throws when the engine refuses it. */
    inject(inp) {
      const [p, n] = write(JSON.stringify(inp));
      const refused = ex.an_inject(p, n);
      ex.an_free(p, n);
      if (refused) throw new Error(`the engine refused the injection: ${message()}`);
    },
    /** The events reported since the last call, oldest first. */
    events() {
      const n = ex.an_events();
      if (!n) return [];
      return out(n).trimEnd().split('\n').map((l) => JSON.parse(l));
    },
    /** The run's time, ms. */
    now: () => ex.an_now(),
    /** The next wake-up, ms of the run, or -1. */
    next: () => ex.an_next(),
  };
}
