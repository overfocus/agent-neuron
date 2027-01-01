// Adds one lesson. Short and few: everything here goes to every step of every run.
import { existsSync, readFileSync, renameSync, writeFileSync } from 'node:fs';

const file = 'memory/lessons.jsonl';
const text = String(JSON.parse(readFileSync(0, 'utf8'))).split(/\s+/).join(' ').trim();
const lines = existsSync(file) ? readFileSync(file, 'utf8').split('\n').filter(Boolean) : [];
const fail = (why) => {
  console.error(why);
  process.exit(1);
};
if (!text || text.length > 300) fail('a lesson has 1 to 300 characters');
if (lines.length >= 20) fail('there are 20 lessons, which is the most: remove one from memory/lessons.jsonl');
if (!lines.some((line) => JSON.parse(line).text === text)) {
  lines.push(JSON.stringify({ text, at: new Date().toISOString() }));
  // Whole or not at all: a run that reads it meanwhile never sees half a line.
  writeFileSync(`${file}.new`, `${lines.join('\n')}\n`);
  renameSync(`${file}.new`, file);
}
process.stdout.write(JSON.stringify({ remembered: text }));
