// A notice as a notification of macOS. The words are given beside the script and not in it, so nothing in a notice is run.
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { words } from './words.mjs';

const { title, text } = words(JSON.parse(readFileSync(0, 'utf8')));
const script = ['on run a', 'display notification (item 2 of a) with title (item 1 of a) sound name "Glass"', 'end run'];
execFileSync('/usr/bin/osascript', [...script.flatMap((line) => ['-e', line]), '--', title, text], { stdio: 'ignore' });
