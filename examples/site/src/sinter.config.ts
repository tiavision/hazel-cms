// These loads fail in the normal course of things (no page at the address, nobody signed in, a page no longer public), and their
// pages say so with `$meta.<name>.error`: keep sinter from reporting them as unhandled.
const shown = new Set(['doc', 'mine', 'myTree', 'myDrafts', 'shared']);

document.addEventListener('sn-error', (event) => {
  if (shown.has((event as CustomEvent<{ resource?: string }>).detail.resource ?? '')) event.preventDefault();
});
