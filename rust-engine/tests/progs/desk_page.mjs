// The desk page's own script, run against a made-up document, clock and desk:
// what it does when a /state request fails. Reads the page from stdin; prints
// `ok <name>` or `not ok <name>: why` for each check, and exits 1 if any failed.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import vm from 'node:vm'

const html = readFileSync(0, 'utf8')
const script = html.match(/<script nonce="[^"]*">([\s\S]*?)<\/script>/)[1]

const waiting = (id) => ({ id, neuron: 'who', title: `question ${id}`, status: 'waiting', yours: true, text: 'made up' })
const state = (ids, over = false) => ({ over, people: [], record: [], items: ids.map(waiting) })
const ok = (body) => ({ status: 200, body })
const DROPPED = { dropped: true } // the connection fails
const HUNG = { hung: true } // no answer ever comes
const STALLED = { status: 200, stalled: true } // the head comes, the body never does

// A desk that answers /state with `answers` in turn, then the last one for good.
function open(answers) {
  let now = 0
  let next = 1
  const timers = new Map()
  const node = (tag = 'div') => {
    const n = {
      tag, value: '', style: {}, dataset: {}, className: '', children: [], own: '', listeners: {},
      appendChild(c) { n.children.push(c); return c },
      addEventListener(k, f) { n.listeners[k] = f },
      get textContent() { return n.own + n.children.map((c) => c.textContent).join('') },
      set textContent(v) { n.own = String(v); n.children = [] },
      querySelector: (q) => all(n).find((c) => (q[0] === '.' ? c.className.split(' ').includes(q.slice(1)) : c.tag === q)) ?? null,
      closest: () => cards().find((c) => c === n || all(c).includes(n)) ?? null,
    }
    return n
  }
  const all = (n) => (n.children ?? []).flatMap((c) => (c.tag ? [c, ...all(c)] : []))
  const named = {}
  for (const id of ['who', 'table', 'over', 'items', 'record']) { named[id] = node() }
  const cards = () => named.items.children.filter((c) => c.className.startsWith('card'))
  const page = { postDropped: false, document: null, requests: 0, posts: 0, inFlight: 0, most: 0, named, cards }
  const document = {
    title: '', activeElement: null,
    getElementById: (id) => named[id],
    createElement: node,
    createTextNode: (t) => ({ textContent: String(t) }),
    querySelectorAll: () => cards(),
    querySelector: (q) => cards().find((c) => q === `[data-item="${c.dataset.item}"]`) ?? null,
  }
  page.document = document
  async function fetch(path, options = {}) {
    if (path === '/answer') {
      page.posts++
      if (page.postDropped) { throw new TypeError('Failed to fetch') }
      return { ok: true, status: 200, json: async () => ({}) } }
    const a = answers[Math.min(page.requests, answers.length - 1)]
    page.requests++
    page.most = Math.max(page.most, ++page.inFlight)
    const never = () => new Promise((_, no) => options.signal?.addEventListener('abort', () => no(new Error('aborted'))))
    let reading = false
    try {
      if (a.dropped) { throw new TypeError('Failed to fetch') }
      if (a.hung) { await never() }
      if (a.slow) { await new Promise((r) => timers.set(next++, { at: now + a.slow, f: r })) }
      reading = Boolean(a.stalled)
    } finally { if (!reading) { page.inFlight-- } }
    const json = async () => {
      if (a.stalled) { try { await never() } finally { page.inFlight-- } }
      return structuredClone(a.body)
    }
    return { ok: a.status === 200, status: a.status, json }
  }
  const context = vm.createContext({
    document, fetch, URLSearchParams, AbortController, console: { error() {} },
    window: { location: { search: '?token=made-up' } },
    setTimeout: (f, ms = 0) => { timers.set(next, { at: now + ms, f }); return next++ },
    clearTimeout: (id) => { timers.delete(id) },
  })
  vm.runInContext(script, context)
  const settle = async () => { for (let i = 0; i < 5; i++) { await new Promise((r) => setImmediate(r)) } }
  page.run = async (ms) => {
    const until = now + ms
    await settle()
    for (;;) {
      const due = [...timers].filter(([, t]) => t.at <= until).sort((a, b) => a[1].at - b[1].at || a[0] - b[0])[0]
      if (!due) { break }
      timers.delete(due[0])
      now = due[1].at
      due[1].f()
      await settle()
    }
    now = until
  }
  page.answer = (id) => vm.runInContext(`answer({ id: ${JSON.stringify(id)} }, "approve")`, context)
  page.says = () => (named.over.style.display === 'block' ? named.over.textContent : '')
  return page
}

const checks = {
  async 'one failure is retried, and the page catches up'() {
    const p = open([ok(state(['q1'])), ok(state(['q1'])), DROPPED, ok(state(['q1', 'q2']))])
    await p.run(6000)
    assert.ok(p.requests >= 8, `${p.requests} requests in 6 s`)
    assert.equal(p.cards().length, 2, 'the new question shows')
    assert.equal(p.says(), '', 'nothing is said once the desk is back')
  },
  async 'a failure is said while cards show, and they stay'() {
    const p = open([ok(state(['q1'])), DROPPED])
    await p.run(1000)
    assert.match(p.says(), /not answering/)
    assert.equal(p.cards().length, 1)
  },
  async 'a server error is retried too'() {
    const p = open([ok(state(['q1'])), { status: 500 }, ok(state(['q1', 'q2']))])
    await p.run(3000)
    assert.equal(p.cards().length, 2)
  },
  async 'a desk that stays away is given up, and the page says so'() {
    const p = open([ok(state(['q1'])), DROPPED])
    await p.run(60000)
    assert.equal(p.requests, 11, 'one answered, ten failed')
    assert.match(p.says(), /stopped answering/)
  },
  async 'only failures in a row count'() {
    const nine = Array(9).fill(DROPPED)
    const p = open([...nine, ok(state(['q1'])), ...nine, ok(state(['q1', 'q2']))])
    await p.run(60000)
    assert.ok(p.requests > 30, `${p.requests} requests`)
    assert.equal(p.cards().length, 2)
  },
  async 'a refused token stops the page at once'() {
    for (const status of [401, 403]) {
      const p = open([ok(state(['q1'])), { status }])
      await p.run(10000)
      assert.equal(p.requests, 2)
      assert.match(p.says(), /refused/)
    }
  },
  async 'the end of the run stops the page'() {
    const p = open([ok(state(['q1'])), DROPPED, ok(state(['q1'], true))])
    await p.run(10000)
    assert.equal(p.requests, 3)
    assert.equal(p.says(), 'The run is over.')
  },
  async 'a request that hangs is a failure'() {
    for (const bad of [HUNG, STALLED]) {
      const p = open([ok(state(['q1'])), bad, ok(state(['q1', 'q2']))])
      await p.run(5500)
      assert.equal(p.requests, 2, 'not cut before 5 s')
      await p.run(1000)
      assert.equal(p.cards().length, 2)
    }
  },
  async 'an answer starts no second loop'() {
    const p = open([ok(state(['q1']))])
    await p.run(1000)
    for (let i = 0; i < 5; i++) { p.answer('q1') }
    await p.run(0)
    assert.equal(p.posts, 5)
    const before = p.requests
    await p.run(7000)
    assert.ok(p.requests - before <= 11, `${p.requests - before} requests in 7 s`)
    assert.equal(p.most, 1, 'one request at a time')
  },
  async 'an answer given during a request is seen at once'() {
    const p = open([{ ...ok(state(['q1'])), slow: 300 }])
    await p.run(1100) // the second request is out
    assert.equal(p.requests, 2)
    p.answer('q1')
    await p.run(250)
    assert.equal(p.requests, 3)
  },
  async 'an edit that got no reply stays, and says so'() {
    const p = open([ok(state(['q1'])), DROPPED, DROPPED, ok(state(['q1', 'q2']))])
    await p.run(100)
    const card = p.cards()[0]
    card.querySelector('textarea').value = 'my long edit'
    card.querySelector('.whyline').value = 'my reason'
    p.postDropped = true
    p.answer('q1')
    await p.run(5000)
    assert.equal(p.cards().length, 2, 'the new question shows')
    const now = p.cards()[0]
    assert.notEqual(now, card, 'the card was made again')
    assert.equal(now.querySelector('textarea').value, 'my long edit')
    assert.equal(now.querySelector('.whyline').value, 'my reason')
    assert.match(now.querySelector('.err').textContent, /no reply/)
    p.postDropped = false
    p.answer('q1')
    assert.equal(now.querySelector('.err').textContent, '', 'a new try clears it')
    assert.equal(p.cards()[1].querySelector('textarea').value, '', 'only on its own card')
  },
  async 'an answered question keeps no text'() {
    const done = { ...state(['q1', 'q2']), record: [{ item: 'q1', kind: 'approve', neuron: 'who' }] }
    done.items[0] = { ...done.items[0], status: 'answered', yours: undefined }
    const p = open([ok(state(['q1', 'q2'])), ok(done)])
    await p.run(100)
    for (const c of p.cards()) { c.querySelector('textarea').value = `for ${c.dataset.item}`; c.querySelector('.err').textContent = 'old' }
    await p.run(2000)
    const [q2, q1] = p.cards()
    assert.deepEqual([q2.dataset.item, q1.dataset.item], ['q2', 'q1'])
    assert.equal(q2.querySelector('textarea').value, 'for q2')
    assert.ok(!q1.textContent.includes('old') && !q1.querySelector('textarea'))
  },
  async 'a late reply does not reopen a run that is over'() {
    const p = open([ok(state(['q1'])), ok(state(['q1'], true)), DROPPED])
    await p.run(1000)
    p.answer('q1')
    await p.run(20000)
    assert.equal(p.requests, 2)
    assert.equal(p.says(), 'The run is over.')
  },
  async 'a person typing keeps the very card'() {
    const p = open([ok(state(['q1'])), ok(state(['q1', 'q2']))])
    await p.run(100)
    const card = p.cards()[0]
    p.document.activeElement = card.querySelector('textarea')
    await p.run(3000)
    assert.equal(p.cards()[0], card)
  },
  async 'answers that fail do not use up the tries'() {
    const p = open([ok(state(['q1'])), DROPPED, DROPPED, DROPPED, ok(state(['q1', 'q2']))])
    await p.run(800)
    p.postDropped = true
    for (let i = 0; i < 20; i++) { p.answer('q1') }
    await p.run(0)
    assert.equal(p.requests, 2)
    await p.run(5000)
    assert.equal(p.cards().length, 2)
  },
  async 'an answer that arrives wakes a page that had given up'() {
    const p = open([ok(state(['q1'])), ...Array(10).fill(DROPPED), ok(state(['q1', 'q2']))])
    await p.run(20000)
    assert.match(p.says(), /stopped answering/)
    p.answer('q1')
    await p.run(2000)
    assert.equal(p.says(), '')
    assert.ok(p.requests > 12, 'it polls again')
  },
  async 'a question the page cannot show is said, and the rest goes on'() {
    const bad = { ...state(['q1', 'q2']), record: null, items: [waiting('q1'), { ...waiting('q2'), notes: { length: 1 } }] }
    const p = open([ok(bad), ok(bad), ok(state(['q1', 'q2']))])
    await p.run(100)
    assert.match(p.says(), /could not show/)
    await p.run(3000)
    assert.equal(p.cards().length, 2)
    assert.equal(p.says(), '')
  },
}

const only = process.argv[2]
let failed = 0
for (const [name, check] of Object.entries(checks)) {
  if (only && !name.includes(only)) { continue }
  try { await check(); console.log(`ok ${name}`) } catch (e) { failed++; console.log(`not ok ${name}: ${e.message.split('\n')[0]}`) }
}
process.exit(failed ? 1 : 0)
