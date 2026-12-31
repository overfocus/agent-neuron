#!/usr/bin/env node
// The mutation check (#56): each mutant is the engine with one deliberate bug,
// listed in mutants.json as exact text edits to one source file. Each must
// fail at least one conformance fixture or probe: that is what shows the
// fixtures pin the rule, now that one engine checks them (decision 0023).
// A rule the scripted fixtures cannot reach (an `http` neuron runs only on the
// real host, CONFORMANCE section 9) names an engine test instead:
// `"test": ["http", "http_timeout"]` is `cargo test --test http http_timeout`,
// run on the mutant after the fixtures, and a failing test is a catch
// (`["--lib", "<filter>"]` names unit tests inside src/, for what a test file cannot reach).
//
//   node rust-engine/mutants/run.mjs               every mutant; exit 1 if one survives
//   node rust-engine/mutants/run.mjs --only <text> the mutants whose name contains <text>
//   node rust-engine/mutants/run.mjs --part 2/3   every third mutant from the second: 1/3, 2/3 and 3/3 are all of them
//   node rust-engine/mutants/run.mjs --all         every failing fixture per mutant, not just the first
//
// Exit 0: every mutant caught. 1: one lived or did not build (or the runner
// itself crashed). 2: a usage
// error, a stale list (an edit's text no longer occurs as many times as it
// says), or an unmutated engine that already fails a fixture.
//
// The engine is first built and run unmutated, so a fixture that fails anyway
// cannot pass for a catch. Each mutant is then built from a scratch copy of
// the crate (its own target dir, rust-engine/target/mutants, so the release
// build is left alone; one run at a time), with docs/ and spec/ linked beside
// it for the files the engine embeds. The real crate is never written.

import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const BUILD_MS = 15 * 60_000;
const CONFORM_MS = 5 * 60_000;

const here = dirname(fileURLToPath(import.meta.url));
const crate = resolve(here, '..');
const root = resolve(crate, '..');
const args = process.argv.slice(2);
const onlyAt = args.indexOf('--only');
const only = onlyAt >= 0 ? args[onlyAt + 1] : undefined;
if (onlyAt >= 0 && (only === undefined || only.startsWith('--'))) usage('--only needs the text a mutant name contains');
const partAt = args.indexOf('--part');
const [, part, parts] = (partAt >= 0 ? /^([1-9]\d?)\/([1-9]\d?)$/.exec(args[partAt + 1] ?? '') : ['', '1', '1']) ?? [];
if (part === undefined || Number(part) > Number(parts)) usage('--part needs k/n, with k from 1 to n');
args.forEach((a, i) => {
  if (!['--only', '--all', '--part'].includes(a) && (onlyAt < 0 || i !== onlyAt + 1) && (partAt < 0 || i !== partAt + 1)) usage(`unknown argument ${a}`);
});
const all = args.includes('--all');

function usage(why) {
  console.error(`${why}\nusage: node rust-engine/mutants/run.mjs [--only <text>] [--part <k/n>] [--all]`);
  process.exit(2);
}

const mutants = JSON.parse(readFileSync(join(here, 'mutants.json'), 'utf8')).filter((m, i) => (!only || m.name.includes(only)) && i % Number(parts) === Number(part) - 1);
if (mutants.length === 0) {
  console.error(only ? `no mutant's name in this part contains "${only}"` : 'mutants.json lists no mutant');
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
// The scratch copy lives at a fixed place in the target dir and is made anew
// on each run, so a run stopped by a signal (whose spawnSync loop no handler
// can interrupt) leaves nothing the next run trips on.
const scratch = join(target, 'scratch');
const cleanUp = () => rmSync(scratch, { recursive: true, force: true });

// Null when the engine built; otherwise why not. The binary is removed first,
// so a build that fails cannot leave the previous one to be tested.
function build(copy) {
  rmSync(bin, { force: true });
  const run = spawnSync('cargo', ['build', '-q'], {
    cwd: copy,
    env: { ...process.env, CARGO_TARGET_DIR: target },
    encoding: 'utf8',
    timeout: BUILD_MS,
  });
  if (run.status === 0) return null;
  return run.error ? String(run.error) : run.stderr || `cargo ended with ${run.status ?? run.signal}`;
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

// The named engine test of a mutant: a test that fails shows the bug, and one
// that cannot run shows nothing. Null when it passed.
function engineTest(copy, test) {
  // `["--lib", "<filter>"]` is the crate's own unit tests (cargo test --lib <filter>).
  const run = spawnSync('cargo', ['test', '-q', ...(test[0] === '--lib' ? test : ['--test', ...test])], {
    cwd: copy,
    env: { ...process.env, CARGO_TARGET_DIR: target },
    encoding: 'utf8',
    maxBuffer: 64 << 20,
    timeout: BUILD_MS,
  });
  return run.status === 0 ? null : `${test.join(' ')} exited ${run.status ?? run.signal ?? run.error}`;
}

const survivors = [];
try {
  cleanUp();
  // A build killed by a signal can leave cargo's incremental cache broken
  // for the same path, which is now fixed: start every run without it.
  rmSync(join(target, 'debug', 'incremental'), { recursive: true, force: true });
  mkdirSync(scratch, { recursive: true });
  const copy = join(scratch, 'rust-engine');
  for (const part of ['Cargo.toml', 'Cargo.lock', 'build.rs', 'src', 'tests']) cpSync(join(crate, part), join(copy, part), { recursive: true });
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
    for (const m of mutants) {
      const bad = m.test && engineTest(copy, m.test);
      if (bad) {
        console.error(`the unmutated engine already fails the test of "${m.name}": ${bad}`);
        process.exitCode = 2;
      }
    }
  }

  if (process.exitCode !== 2) {
    for (const m of mutants) {
      const original = readFileSync(join(copy, m.file), 'utf8');
      writeFileSync(join(copy, m.file), mutated.get(m));
      let error;
      let tested; // the engine test's verdict, run while the mutant is still in the copy
      try {
        error = build(copy);
        if (!error && m.test) {
          const first = conform(!all);
          tested = { first, bad: first.failed.length || first.broke ? null : engineTest(copy, m.test) };
        }
      } finally {
        writeFileSync(join(copy, m.file), original);
      }
      if (error) {
        console.log(`BUILD  ${m.name}\n${error}`);
        survivors.push(`${m.name} (does not build)`);
        continue;
      }
      const { failed, broke } = tested?.first ?? conform(!all);
      const bad = tested?.bad;
      if (bad) console.log(`caught ${m.name} <- test ${bad}`);
      else if (broke) console.log(`caught ${m.name} <- ${broke}`);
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
