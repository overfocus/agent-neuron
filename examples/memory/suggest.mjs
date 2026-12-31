// A stand-in for an agent that says what is worth remembering. Here that is what a customer said, unless it is known already.
// Anybody can be a customer, so this is a proposal and no more.
import { readFileSync } from 'node:fs';

const { customer, said, lessons } = JSON.parse(readFileSync(0, 'utf8'));
if (said && !lessons.includes(said)) {
  process.stdout.write(JSON.stringify({ title: 'Remember this for every run?', notes: [`${customer} said it`], proposal: said }));
}
