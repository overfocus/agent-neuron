// A notice as a post to a webhook. The address is a secret: it comes from NOTIFY_URL and is never printed.
// The body is {"text": ...}, which many chat services take. Change it to what yours wants.
import { readFileSync } from 'node:fs';
import { words } from './words.mjs';

const { title, text } = words(JSON.parse(readFileSync(0, 'utf8')));
const fail = (why) => {
  console.error(why);
  process.exit(1);
};
if (!process.env.NOTIFY_URL) fail('NOTIFY_URL is not set');
const answer = await fetch(process.env.NOTIFY_URL, {
  method: 'POST',
  headers: { 'content-type': 'application/json' },
  body: JSON.stringify({ text: `${title}: ${text}` }),
}).catch(() => fail('the webhook cannot be reached'));
if (!answer.ok) fail(`the webhook answered ${answer.status}`);
