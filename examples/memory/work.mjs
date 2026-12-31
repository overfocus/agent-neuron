// A stand-in for an agent: it greets a customer, and follows a lesson if there is one. A real one would get `lessons` in its prompt.
import { readFileSync } from 'node:fs';

const { customer, lessons } = JSON.parse(readFileSync(0, 'utf8'));
const first = lessons.some((l) => /first name/i.test(l));
process.stdout.write(JSON.stringify(first ? `Hi ${customer.split(' ')[0]}!` : `Dear ${customer},`));
