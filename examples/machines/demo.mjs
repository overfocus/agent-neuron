// npm run demo:machines
//
// The other machine is a container: a bare Linux that gets the engine and a copy of this folder, and nothing else.
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const target = join(here, '../../rust-engine/target');
const engine = process.env.NEURON_ENGINE ?? join(target, 'release/neuron-engine');
const box = 'neuron-box';
const sh = (argv, stdio = 'pipe') => spawnSync(argv[0], argv.slice(1), { cwd: here, stdio, encoding: 'utf8' });
const must = (argv) => {
  const r = sh(argv);
  if (r.status !== 0) throw new Error(`${argv.slice(0, 3).join(' ')}: ${r.error?.message ?? r.stderr.trim()}`);
  return r.stdout.trim();
};

// What `scripts/release.sh` built, if it did; else the latest release.
const built = existsSync(join(target, 'dist/install.sh'));
const release = 'https://github.com/overfocus/agent-neuron/releases/latest/download';
let code = 1;
let ours = false;
try {
  must(['docker', 'run', '-d', '--rm', '--name', box, 'alpine:3', 'sleep', '600']);
  ours = true;
  must(['docker', 'cp', here, `${box}:/work`]);
  if (built) must(['docker', 'cp', join(target, 'dist'), `${box}:/dist`]);
  const from = built ? 'file:///dist' : release;
  must(['docker', 'exec', '-e', 'BIN=/usr/local/bin', '-e', `FROM=${from}`, box, 'sh', '-ec', 'apk add -q curl; curl -fsSL "$FROM/install.sh" -o /tmp/install.sh; sh /tmp/install.sh']);
  console.log('Who is there?');
  sh([engine, 'peers', 'docker.peers.json'], 'inherit');
  console.log('\nEach script, here and there:');
  code = sh([engine, 'run', 'machines.network.json', '--inputs', 'machines.inputs.jsonl', '--peers', 'docker.peers.json'], 'inherit').status;
  const left = must(['docker', 'exec', box, 'sh', '-c', 'ps -o args | grep "[n]euron-engine" || true']);
  console.log(`\nStill running on the machine: ${left || 'nothing'}`);
} catch (e) {
  console.error(String(e.message));
} finally {
  // `--rm`: a container that is stopped is gone.
  if (ours) sh(['docker', 'stop', '-t', '0', box]);
}
process.exit(code ?? 1);
