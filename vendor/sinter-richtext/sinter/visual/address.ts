/**
 * An address as people type it, as a link's: `example.com` → `https://example.com`, `ana@example.com` → `mailto:…`,
 * `+49 30 123 45` → `tel:…`; and, unless only `complete` ones are asked for, `/a/path`, `#part` and an app's own
 * (`entry:01JF…`). Undefined for anything else, a script's address included.
 */
export function address(input: string, complete = false): string | undefined {
  const text = input.trim();
  if (!text || /^(?:javascript|vbscript|data|file|blob):/i.test(text)) return undefined;
  if (/^(?:https?:\/\/|mailto:|tel:)[^\s"]+$/i.test(text)) return text.replace(/^[a-z]+:/i, (s) => s.toLowerCase());
  if (/^[^\s"@/:]+@[\w-]+(?:\.[\w-]+)+$/.test(text)) return `mailto:${text}`;
  if (/^\+?[\d\s()/.-]{6,}$/.test(text) && text.replace(/\D/g, '').length >= 6) return `tel:${text.replace(/\(0\)/, '').replace(/[^\d+]/g, '')}`;
  if (/^[\p{L}\p{N}_-]+(?:\.[\p{L}\p{N}_-]+)*\.\p{L}{2,}(?::\d+)?(?:[/?#][^\s"]*)?$/iu.test(text)) return `https://${text}`;
  if (!complete && (/^[a-z][a-z\d+.-]*:[^\s"]+$/i.test(text) || (/^(?:[/#?]|\.\.?\/)[^"\n]*$/.test(text) && !text.startsWith('//')))) return text.replace(/ /g, '%20');
  return undefined;
}
