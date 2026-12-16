#!/usr/bin/env node
// The mutation check (#56): each mutant is the engine with one deliberate bug,
// listed in mutants.json as exact text edits to one source file. Each must
// fail at least one conformance fixture or probe: that is what shows the
// fixtures pin the rule, now that one engine checks them (decision 0023).
//
//   node rust-engine/mutants/run.mjs               every mutant; exit 1 if one survives
//   node rust-engine/mutants/run.mjs --only <text> the mutants whose name contains <text>
//   node rust-engine/mutants/run.mjs --all         every failing fixture per mutant, not just the first
//
// Exit 0: every mutant caught. 1: one lived or did not build. 2: a usage
// error, a stale list (an edit's text no longer occurs as many times as it
// says), or an unmutated engine that already fails a fixture.
//
// The engine is first built and run unmutated, so a fixture that fails anyway
// cannot pass for a catch. Each mutant is then built from a scratch copy of
// the crate (its own target dir, rust-engine/target/mutants, so the release
// build is left alone; one run at a time), with docs/ and spec/ linked beside
// it for the files the engine embeds. The real crate is never written.

import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const BUILD_MS = 15 * 60_000;
const CONFORM_MS = 5 * 60_000;

const here = dirname(fileURLToPath(import.meta.url));
const crate = resolve(here, '..');
const root = resolve(crate, '..');
const args = process.argv.slice(2);
for (const a of args) {
  if (a.startsWith('--') && a !== '--only' && a !== '--all') usage(`unknown flag ${a}`);
}
const onlyAt = args.indexOf('--only');
const only = onlyAt >= 0 ? args[onlyAt + 1] : undefined;
if (onlyAt >= 0 && (only === undefined || only.startsWith('--'))) usage('--only needs the text a mutant name contains');
const all = args.includes('--all');

function usage(why) {
  console.error(`${why}\nusage: node rust-engine/mutants/run.mjs [--only <text>] [--all]`);
  process.exit(2);
}

const mutants = JSON.parse(readFileSync(join(here, 'mutants.json'), 'utf8')).filter((m) => !only || m.name.includes(only));
if (mutants.length === 0) {
  console.error(only ? `no mutant's name contains "${only}"` : 'mutants.json lists no mutant');
  process.exit(2);
}

// Every edit must apply to today's source, in order, before anything is
// built: a mutant whose text moved is a stale list, reported as such, not a
// survivor. Each mutant's text is what the real file holds after its earlier
// edits.
const stale = [];
const mutated = new Map();
for (const m of mutants) {
  let text = readFileSync(join(crate, m.file), 'utf8');
  for (const [from, to, count = 1] of m.edits) {
    const n = text.split(from).length - 1;
    if (n !== count) stale.push(`${m.name}: ${m.file} has ${n} of ${JSON.stringify(from.slice(0, 60))}, wants ${count}`);
    text = text.split(from).join(to);
  }
  mutated.set(m, text);
}
if (stale.length) {
  console.error(`mutants.json no longer matches the source:\n  ${stale.join('\n  ')}`);
  process.exit(2);
}

const target = join(crate, 'target', 'mutants');
const bin = join(target, 'debug', 'neuron-engine');
let scratch;
const cleanUp = () => scratch && rmSync(scratch, { recursive: true, force: true });
for (const signal of ['SIGINT', 'SIGTERM']) {
  process.on(signal, () => {
    cleanUp();
    process.exit(130);
  });
}

function build(copy) {
  const run = spawnSync('cargo', ['build', '-q'], {
    cwd: copy,
    env: { ...process.env, CARGO_TARGET_DIR: target },
    encoding: 'utf8',
    timeout: BUILD_MS,
  });
  return run.status === 0 ? null : run.error ? String(run.error) : run.stderr;
}

// The fixtures and probes that fail, or why conform could not say.
function conform(stopAtFirst) {
  const failed = [];
  for (const dir of ['spec/fixtures', 'spec/probes']) {
    const run = spawnSync(bin, ['conform', dir], { cwd: root, encoding: 'utf8', maxBuffer: 64 << 20, timeout: CONFORM_MS });
    if (run.error?.code === 'ETIMEDOUT') return { failed, broke: `conform ${dir} ran past ${CONFORM_MS / 1000} s` };
    if (run.error) return { failed, broke: String(run.error) };
    for (const line of run.stdout.split('\n')) if (line.startsWith('fail ')) failed.push(line.slice(5));
    // Exit 1 with no failed fixture named is conform itself breaking.
    if (run.status !== 0 && failed.length === 0) return { failed, broke: `conform ${dir} exited ${run.status ?? run.signal}` };
    if (failed.length && stopAtFirst) break;
  }
  return { failed };
}

const survivors = [];
try {
  scratch = mkdtempSync(join(tmpdir(), 'neuron-mutants-'));
  const copy = join(scratch, 'rust-engine');
  for (const part of ['Cargo.toml', 'Cargo.lock', 'build.rs', 'src']) cpSync(join(crate, part), join(copy, part), { recursive: true });
  symlinkSync(join(root, 'docs'), join(scratch, 'docs'));
  symlinkSync(join(root, 'spec'), join(scratch, 'spec'));
  mkdirSync(target, { recursive: true });

  const baseError = build(copy);
  if (baseError) {
    console.error(`the unmutated engine does not build:\n${baseError}`);
    process.exitCode = 2;
  } else {
    const base = conform(false);
    if (base.broke || base.failed.length) {
      console.error(`the unmutated engine already fails: ${base.broke ?? base.failed.join(', ')}`);
      process.exitCode = 2;
    }
  }

  if (process.exitCode !== 2) {
    for (const m of mutants) {
      const original = readFileSync(join(copy, m.file), 'utf8');
      writeFileSync(join(copy, m.file), mutated.get(m));
      let error;
      try {
        error = build(copy);
      } finally {
        writeFileSync(join(copy, m.file), original);
      }
      if (error) {
        console.log(`BUILD  ${m.name}\n${error}`);
        survivors.push(`${m.name} (does not build)`);
        continue;
      }
      const { failed, broke } = conform(!all);
      if (broke) console.log(`caught ${m.name} <- ${broke}`);
      else if (failed.length) console.log(`caught ${m.name} <- ${all ? failed.join(', ') : failed[0]}`);
      else {
        console.log(`LIVED  ${m.name}`);
        survivors.push(m.name);
      }
    }
    console.log(`${mutants.length - survivors.length} of ${mutants.length} mutants caught`);
    if (survivors.length) {
      console.log(`not caught:\n  ${survivors.join('\n  ')}`);
      process.exitCode = 1;
    }
  }
} finally {
  cleanUp();
}
