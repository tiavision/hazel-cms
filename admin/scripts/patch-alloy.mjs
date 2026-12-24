// Patches @tiavision/sinter-alloy 0.2.1 after `npm install` (package.json `postinstall`), until the fix is in a
// release: a sortable measures its rows with `querySelectorAll('li[data-al-key]')`, which also finds the rows of
// a sortable nested in one of its rows (the admin's page tree: one sortable per sibling group). A pointer drag in
// a group with an open subpage then drops at the wrong place. Only the group's own rows are measured here.
import { readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';

const require = createRequire(import.meta.url);
const root = dirname(require.resolve('@tiavision/sinter-alloy/package.json'));
const file = join(root, 'sinter/components/alloy-sortable.ts');
const before = "this.root.querySelectorAll<HTMLElement>('li[data-al-key]')";
const after = "this.root.querySelectorAll<HTMLElement>(':scope > ul > li[data-al-key]')";
const src = readFileSync(file, 'utf8');
if (src.includes(after)) process.exit(0);
if (!src.includes(before)) {
  console.error(`patch-alloy: ${file} has changed; check whether nested sortables still need this patch`);
  process.exit(1);
}
writeFileSync(file, src.replace(before, after));
console.log('patch-alloy: a sortable measures only its own rows (nested sortables in the page tree)');
