// The shared Markdown corpus: hazel-cms stores the tree it builds in Rust beside each published
// Markdown field. It must be the tree sinter-markdown's md.parse builds, so a page renders the
// same from either. The JSON is written by `cargo test -p hazel-cms-core --test markdown_corpus`.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { parse } from '../node_modules/@tiaforge-ui/sinter-markdown/sinter/parse';

const dir = join(import.meta.dirname, '../../../tests/markdown');

for (const file of readdirSync(dir).filter((f) => f.endsWith('.md'))) {
  test(`md.parse matches the stored tree: ${file}`, () => {
    const source = readFileSync(join(dir, file), 'utf8');
    const stored = JSON.parse(readFileSync(join(dir, file.replace(/\.md$/, '.json')), 'utf8'));
    expect(JSON.parse(JSON.stringify(parse(source)))).toEqual(stored);
  });
}
