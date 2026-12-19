# Decision record 0036: the journal on the page (2026-12-19)

**Status: decided (Kevin, 2026-12-19): every recommendation, as answered at the end.** This record revisits
one line of [decision 0035](0035-the-journal-for-the-brain.md) (section 2: the page host "keeps no files: not
offered there"; "a journal in the page host" under what it does not build) for the site's /brain section. P0 is
built (#105, main ddcf33e); P1 to P3 follow section 9.

Checked on main `77f4ea0` (v0.19.0).

## The need

The site's /brain runs a small brain (a handful of made-up vaults) on the page host
([decision 0033](0033-the-page-host.md)). A visitor types questions; the answers deposit salience on the notes they
used (SPEC 4.5); the trail is kept in the visitor's browser (`localStorage`), so the next visit ranks first what
they used before. The page host must take a journal handed in from the page and hand back what it appends.

## What exists

- **The engine already carries lines without a file.** `Engine::carry(lines, start)` and
  `Engine::set_journal(Journal::memory(..))` are how the fixture runner gives a run its `journal` and collects its
  `expectJournal` (`rust-engine/src/journal.rs`, `engine.rs`:1456-1481). On a virtual host the `run` line's
  `start` is the carry's `start` (`time_zero_known`, `engine.rs`:1970-1978), and each `ground` line's `at` is
  `start + t`. The page host is a virtual host, so this path is the one it needs.
- **What only a file has.** The compaction and the new journal's house live inside `Journal::load` and
  `Journal::house`, which read the file and `/dev/urandom`; `Engine::use_journal` reads `SystemTime::now`, which
  panics on `wasm32-unknown-unknown`. None of them can serve the page as they stand.
- **The WebAssembly build is broken on main.** `npm run engine:page` fails since J2:
  `journal.rs`:128 and :130 use `std::os::unix::fs::MetadataExt` outside `#[cfg(unix)]`. It slipped through
  because the build is not part of `npm run check` (0033, "What it costs"). Nothing can rebuild the module from
  main until it is fixed.

## 1. The JavaScript API

Options:

1. **A `journal` option at `openPage`, and `page.journal()` returning the whole text to store.** The option is the
   stored text (the file's format: JSON lines, `''` for a new journal); absent, the page host keeps no journal and
   is what it is today. `page.journal()` returns the journal as it should now stand (the compacted lines, the
   `run` line, every line appended since), or `null` when nothing changed since the last call. The page stores it
   with one `setItem`.
2. **A drain of the appended lines, like `page.events()`**, plus the compacted text once after the open. Two
   things to store, and `localStorage` has no append: an append is `getItem`, concatenate, `setItem`, a whole
   rewrite anyway.
3. **A callback option, `onJournal(line)`**, called as each write happens. The same rewrite per line, run while
   the engine is busy (0033: a program may not call back into the page then), and a third import.

**Recommendation: 1.** Every store is a whole replacement, which is what 4.5.2's "rename over the old one" buys a
file, and the page needs one line: `const j = page.journal(); if (j !== null) localStorage.setItem(key, j)`. The
format being the file's lets a visitor's journal be handed to `run --journal` as it is.

## 2. The rules: the page stores, the engine decides

**Recommendation: 4.5.1 and 4.5.2 apply unchanged, with the engine doing every one that is about lines** (the
refusals, the house check, compaction at load, the `run` line, a `ground` line per write) and the page doing the
storing. Concretely: `journal.rs`'s compaction becomes a function of the lines (the file's `load` keeps calling
it), and the house takes its `id` from its caller (the file: `/dev/urandom`; the page: 16 bytes of
`crypto.getRandomValues`, hex, made by `page.mjs`). The open refuses what the stored lines do not agree with, as
`run --journal` does, before the page has stored anything, so a journal is never overwritten by a network it does
not agree with. Torn last lines cannot happen (`setItem` is all or nothing); the loader's rule for them is kept
and costs nothing. The alternative, rules re-written in JavaScript, is a second implementation of 4.5.1 with no
fixture holding it.

## 3. The wall clock

The engine has no clock on the page (0033: "keeps the engine free of any clock"). **Recommendation:** `page.mjs`
reads `Date.now()` at the open and passes it as the run's start (an option `now` overrides it, for tests); a
`ground` line's `at` is `start + t`. For that to be a wall instant the page must step run time at the wall's rate
(`advance(Date.now() - start)`, as a frame loop does); a page that runs its clock faster writes instants in the
future, which the next visit reads as 0 (4.5.1's clamp), harmless but wrong. Appendix C says so. A hidden tab
whose frames stop catches up at its next `advance`. A clock set back is 4.5.1's case already. The alternative, a
clock import the engine calls, undoes 0033's design for one feature.

## 4. One writer: two tabs on one key

Every tab of the site's origin shares one `localStorage`. Two tabs that both load, compact and write would lose
each other's lines (the later rewrite wins). Options for the second tab:

1. **Carry the trail, keep no journal.** It runs with what was stored (a carried ground without a journal, which
   4.5.1 allows and the fixtures do), writes nothing, and says so ("another tab is keeping this trail").
2. Refuse to open, as 4.5.2's file rule does. The visitor gets no brain in that tab.
3. Both write. Not 4.5.2.

**Recommendation: 1**, with the lock taken through the Web Locks API (`navigator.locks.request(key,
{ifAvailable: true}, ...)`, held for the page's life and released by the browser when the tab closes, as the OS
releases a file lock), and taken *before* the stored text is read. A tab that cannot take it opens with
`carry: text` in place of `journal: text`: the same lines carried, nothing kept, `page.journal()` always `null`.

## 5. Size

`localStorage` holds about 5 MB per origin, shared with every other page of the site. Compacted, a journal is the
house (about 120 bytes) and about 80 bytes per place: 200 notes is 16 KB. A visit appends one line per deposit,
one per answer (per-item deposits, 0035 1b, are not built). **Recommendation:** no limit in the engine; the page
stops storing past a budget of its own (256 KB is about 3,000 deposits), and a `setItem` that throws
(`QuotaExceededError`) is 4.5.2's failed write: said once, the run goes on. Compaction stays at load only; the next
visit compacts.

## 6. Privacy

The journal holds places (note paths of the made-up vaults) and instants: which notes a visitor's questions
reached, and when. Never the question text. **Recommendation:** nothing leaves the browser (the module has two
imports, `start` and `call`, and no network; the site sends no storage anywhere); a vault program deposits only on
places from its own fixed list of notes, never on a string made from the visitor's text; the page has a "forget"
control (`removeItem`); the house `id` is random and never sent, so it identifies a journal, not a visitor. A
browser that clears script storage (private windows; Safari after seven days without a visit) loses the trail,
which is a new journal on the next visit.

## 7. SPEC text or not

**Recommendation: Appendix C only (informative), like the rest of the page host.** Its journal bullet loses "the
page host ... offer[s] none" and gains a sentence: the page host takes a journal's lines from its page and hands
back the journal to store; the page keeps the one-writer rule with a lock, and steps run time at the wall's rate.
4.5.1 is already normative for any carried ground, and 4.5.2 speaks of "an engine that offers" a journal file; the
page host offers the lines, the page the storing. No fixture changes. The Appendix C edit changes the contract
digest (`contract.rs` hashes SPEC.md), as any SPEC edit does.

## 8. Tests

- `rust-engine/tests/page.rs`: drop `fx.journal.is_none()` from `hostable`. The 7 journal fixtures that run are
  run by the page host with the lines carried at start 0, their events compared as today and the lines it
  appends compared with `expectJournal`. The 10 that refuse go to a second test: the page host's open refuses
  each (`hostable` skips every refusal today, so this test is new). As built: 9 of them, for their journal; the
  empty list is skipped, because on the page an empty stored text is a new journal (4.5.2's empty file), not
  4.5.1's empty list.
- A Node test of `page.mjs` on the WebAssembly build (Node 22 has `crypto` and `WebAssembly`; `localStorage` and
  `navigator.locks` stubbed): a new journal gets a house with a 32-hex `id`; a deposit returns a text with the
  `run` line and one `ground` line at `start + t`; a second open from that text with every instant moved a day
  back carries the aged trail (the J2 test, on the page); a journal of another `name` is refused and the stored
  text is untouched; with the lock held, the second open carries and `page.journal()` stays `null`.
- **`npm run check` builds the page crate** (`cargo check --target wasm32-unknown-unknown` on `rust-engine/web/`),
  so the break above cannot happen again. It needs the target installed; CONTRIBUTING says so.

## 9. Build order

| Step | Scope | Gate |
|---|---|---|
| P0 | the WebAssembly build again: `journal.rs`'s file code under `#[cfg(unix)]`; the wasm check in `npm run check` | `npm run engine:page` and `npm run demo:page` pass |
| P1 | `journal.rs`: compaction as a function of lines, the house taking its `id`; the file journal unchanged in behaviour | `tests/journal.rs` unchanged and green |
| P2 | the web crate and `page.mjs`: the `journal` option, `now`, the read-only carry, `page.journal()`; Appendix C | section 8's tests; the size of the module (about 180 KB gzipped) stated in the PR |
| P3 | the site's /brain: the lock, `localStorage`, the budget, "forget" | a browser check: ask, reload, the ranking moves the way the trail says; a second tab says it keeps nothing |

P0 is a fix that stands without this record and should merge first.

## What this deliberately does not build

A journal file on the page, or IndexedDB; storage inside the engine; a clock import; compaction during a visit;
a program-facing read of the ground (0012, open): a vault program reads the trail from the text the page last
stored, which lags the engine by at most one step, and `page.journal()` cannot be called from inside a program
(the engine is busy); journals shared between tabs, devices or visitors; anything sent off the browser.

One thing the page differs in from 0035's brain: there each vault is a peer with its own journal; on the page the
vaults are neurons of one network (the page host refuses composed files), with one ground and one journal, so a
place must name its vault (`vault-a/notes/tides.md`).

## Kevin's answers (2026-12-19)

All seven as recommended:

1. The API: `page.journal()` returning the whole text to store (recommended), a drain of lines, or a callback?
2. The rules: the engine's, unchanged, with compaction and the house made functions of lines (recommended)?
3. The clock: `Date.now()` at the open, with the page stepping run time at the wall's rate (recommended)?
4. A second tab: carry read-only and keep nothing, under a Web Lock (recommended), or refuse to open?
5. Size: a page budget (256 KB) and quota failures said once, no engine limit (recommended)?
6. SPEC: Appendix C only (recommended)?
7. P0 (the broken WebAssembly build, and its check in `npm run check`) merges first, on its own (recommended)?

Answered: 1. `page.journal()` returns the whole text to store. 2. The engine's rules, unchanged; compaction and
the house become functions of lines. 3. `Date.now()` at the open, the page stepping run time at the wall's rate.
4. A second tab carries read-only and keeps nothing, under a Web Lock. 5. A page budget of 256 KB, quota failures
said once, no engine limit. 6. Appendix C only. 7. P0 merged first, on its own (#105).
