// Both answers about one script, as one line.
import { readFileSync } from 'node:fs';

const { inputs } = JSON.parse(readFileSync(0, 'utf8'));
const where = inputs.map((i) => `${i.system} ${i.ok ? 'works' : `FAILS (it said "${i.got}")`}`).sort();
process.stdout.write(JSON.stringify(`${inputs[0].script}: ${where.join(', ')}`));
