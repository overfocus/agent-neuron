#!/usr/bin/env node
// The mutation check (#56): each mutant is the engine with one deliberate bug,
// listed in mutants.json as exact text edits to one source file. Each must
// fail at least one conformance fixture or probe: that is what shows the
// fixtures pin the rule, now that one engine checks them (decision 0023).
//
//   node rust-engine/mutants/run.mjs              every mutant; exit 1 if one survives
//   node rust-engine/mutants/run.mjs --only <text> the mutants whose name contains <text>
//   node rust-engine/mutants/run.mjs --all        every failing fixture per mutant, not just the first
//
// A mutant is built from a scratch copy of the crate (its own target dir under
// rust-engine/target/mutants, so the release build is left alone), with
// docs/ and spec/ linked beside it for the files the engine embeds.

import { spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const crate = resolve(here, '..');
const root = resolve(crate, '..');
const args = process.argv.slice(2);
const onlyAt = args.indexOf('--only');
const only = onlyAt >= 0 ? args[onlyAt + 1] : undefined;
const all = args.includes('--all');

const mutants = JSON.parse(readFileSync(join(here, 'mutants.json'), 'utf8')).filter((m) => !only || m.name.includes(only));
if (mutants.length === 0) {
  console.error(only ? `no mutant's name contains "${only}"` : 'mutants.json lists no mutant');
  process.exit(2);
}

// Every edit must apply to today's source before anything is built: a mutant
// whose text moved is a stale list, reported as such, not a survivor.
const stale = [];
for (const m of mutants) {
  const source = readFileSync(join(crate, m.file), 'utf8');
  for (const [from, , count = 1] of m.edits) {
    const n = source.split(from).length - 1;
    if (n !== count) stale.push(`${m.name}: ${m.file} has ${n} of ${JSON.stringify(from.slice(0, 60))}, wants ${count}`);
  }
}
if (stale.length) {
  console.error(`mutants.json no longer matches the source:\n  ${stale.join('\n  ')}`);
  process.exit(2);
}

const scratch = mkdtempSync(join(tmpdir(), 'neuron-mutants-'));
const copy = join(scratch, 'rust-engine');
for (const part of ['Cargo.toml', 'Cargo.lock', 'build.rs', 'src']) cpSync(join(crate, part), join(copy, part), { recursive: true });
symlinkSync(join(root, 'docs'), join(scratch, 'docs'));
symlinkSync(join(root, 'spec'), join(scratch, 'spec'));
const target = join(crate, 'target', 'mutants');
mkdirSync(target, { recursive: true });
const bin = join(target, 'debug', 'neuron-engine');

const survivors = [];
try {
  for (const m of mutants) {
    const original = readFileSync(join(crate, m.file), 'utf8');
    let text = original;
    for (const [from, to] of m.edits) text = text.split(from).join(to);
    writeFileSync(join(copy, m.file), text);
    const build = spawnSync('cargo', ['build', '-q'], { cwd: copy, env: { ...process.env, CARGO_TARGET_DIR: target }, encoding: 'utf8' });
    writeFileSync(join(copy, m.file), original);
    if (build.status !== 0) {
      console.log(`BUILD  ${m.name}\n${build.stderr}`);
      survivors.push(`${m.name} (does not build)`);
      continue;
    }
    const failed = [];
    for (const dir of ['spec/fixtures', 'spec/probes']) {
      const run = spawnSync(bin, ['conform', dir], { cwd: root, encoding: 'utf8', maxBuffer: 64 << 20 });
      for (const line of run.stdout.split('\n')) if (line.startsWith('fail ')) failed.push(line.slice(5));
      if (failed.length && !all) break;
    }
    if (failed.length) console.log(`caught ${m.name} <- ${all ? failed.join(', ') : failed[0]}`);
    else {
      console.log(`LIVED  ${m.name}`);
      survivors.push(m.name);
    }
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
console.log(`${mutants.length - survivors.length} of ${mutants.length} mutants caught`);
if (survivors.length) {
  console.log(`not caught:\n  ${survivors.join('\n  ')}`);
  process.exit(1);
}
