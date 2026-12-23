// The neuron after the person: it stands for whatever must not happen without
// a yes. It is handed the approved text and nothing about who approved it: that
// is on the run's stderr (`desk answer:`) and in the signed files.
import { text } from 'node:stream/consumers';

const approved = JSON.parse(await text(process.stdin));
console.log(JSON.stringify(`published: ${approved}`));
