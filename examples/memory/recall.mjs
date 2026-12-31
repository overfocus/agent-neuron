// What came in, with everything that is remembered beside it.
import { existsSync, readFileSync } from 'node:fs';

const file = 'memory/lessons.jsonl';
const lessons = existsSync(file) ? readFileSync(file, 'utf8').split('\n').filter(Boolean).map((line) => JSON.parse(line).text) : [];
process.stdout.write(JSON.stringify({ ...JSON.parse(readFileSync(0, 'utf8')), lessons }));
