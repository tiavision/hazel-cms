import { languages } from '@tiaforge-ui/sinter/content';
import { inlang } from '@tiaforge-ui/sinter/messages/content';

/**
 * The admin is built once per language (build.mjs), each build with one language: its addresses stay the same, and the
 * server answers with the page in the language of the browser (crates/hazel-cms-http/src/admin_ui.rs).
 */
const language = process.env.ADMIN_LANGUAGE ?? 'en';
export const locales = languages({ base: language, list: [language] });
/** The texts: `m.say.today()` is `say.today` in messages/en.json and messages/de.json. */
export const m = inlang();
