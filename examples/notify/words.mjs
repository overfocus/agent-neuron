// What a notice says to a person (docs/SPEC.md, Appendix D).
export function words(n) {
  const who = n.to?.length ? ` for ${n.to.join(' or ')}` : '';
  const what = (n.title ?? n.description ?? n.neuron)?.replace(/[.]$/, '');
  const until = n.until && new Date(n.until).toLocaleString();
  const said = {
    asked: () => `A question${who}: ${what}. Until ${until}.`,
    reminder: () => `Still waiting${who}: ${what}. Until ${until}.`,
    closed: () => `No longer waiting: ${what} (${n.status}${n.by ? ` by ${n.by}` : ''}).`,
    ended: () => (n.ok ? 'The run is over.' : 'The run is over, and something in it failed.'),
  };
  return { title: n.network ?? 'A run needs you', text: said[n.what]?.() ?? n.what };
}
