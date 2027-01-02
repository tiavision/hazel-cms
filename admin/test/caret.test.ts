// @ts-expect-error it has no types, and one test needs none
import { JSDOM } from 'jsdom';
import { beforeAll, expect, test, vi } from 'vitest';
import { ShownText } from '../src/caret';

beforeAll(() => {
  const { window } = new JSDOM();
  for (const name of ['window', 'document', 'Document', 'Event'] as const) vi.stubGlobal(name, name == 'window' ? window : window[name]);
});

/** A field as the form has it: what is typed goes to `value`, and the field shows that. */
function field(value: string) {
  const el = document.createElement('input');
  const form = { value };
  el.addEventListener('input', () => (form.value = el.value));
  return { el, form, text: new ShownText(el, () => form.value) };
}

const later = () => new Promise((resolve) => setTimeout(resolve));

// Japanese or Chinese, an accent typed in two keys, most of what a phone's keyboard types. A browser runs the microtasks
// after each event.
test.each([['Firefox', ['compositionend', 'input']], ['Chrome', ['input', 'compositionend']]])('a composed word stays, in the order of %s', async (_, order) => {
  const { el, form, text } = field('Caf');
  el.dispatchEvent(new Event('compositionstart'));
  // what someone else types meanwhile waits
  text.show();
  el.value = 'Café';
  for (const type of order) {
    el.dispatchEvent(new Event(type));
    await Promise.resolve();
  }
  await later();
  expect([el.value, form.value]).toEqual(['Café', 'Café']);
  form.value = 'Cafés';
  text.show();
  expect(el.value).toBe('Cafés');
});
