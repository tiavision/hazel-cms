// What went wrong, in the page's language. The server says it in English, with a code for each: in English
// its own words are shown, elsewhere the texts for the code (`error` and `field` in messages/). What has no
// code, or one nobody meets in the admin, stays in English.
import { getLocale, m } from '@tiaforge-ui/sinter/messages';

/** By the `code` of an error's body. */
const ERRORS: { [code: string]: () => string } = {
  already_member: () => m.error.alreadyMember(),
  bad_request: () => m.error.badRequest(),
  busy: () => m.error.busy(),
  changed: () => m.error.typeChanged(),
  comments_off: () => m.error.commentsOff(),
  passage_changed: () => m.talk.noLongerFits(),
  resolved: () => m.error.threadResolved(),
  conflict: () => m.error.conflict(),
  defined_in_file: () => m.error.definedInFile(),
  entry_exists: () => m.error.entryExists(),
  exists: () => m.error.typeExists(),
  file_type_not_allowed: () => m.error.fileType(),
  forbidden: () => m.error.forbidden(),
  has_children: () => m.error.hasChildren(),
  has_entries: () => m.error.hasEntries(),
  in_use: () => m.error.inUse(),
  internal: () => m.error.internal(),
  last_admin: () => m.error.lastAdmin(),
  last_owner: () => m.error.lastOwner(),
  live_restarted: () => m.error.liveRestarted(),
  no_access: () => m.error.noAccess(),
  no_space_models: () => m.error.noSpaceModels(),
  not_found: () => m.error.notFound(),
  not_published: () => m.error.notPublished(),
  owns_spaces: () => m.error.ownsSpaces(),
  person_not_found: () => m.error.personNotFound(),
  personal: () => m.error.forbidden(),
  provider_unavailable: () => m.error.provider(),
  scheduled: () => m.error.scheduled(),
  shared_with_others: () => m.error.sharedWithOthers(),
  too_large: () => m.error.tooLarge(),
  too_many_comments: () => m.error.tooManyComments(),
  too_many_connections: () => m.error.tooManyConnections(),
  unauthenticated: () => m.error.unauthenticated(),
  webhooks_unavailable: () => m.error.webhooksUnavailable(),
};

/** By the `code` of a field's error: a keyword of JSON Schema, or a word of the CMS. `n` is the limit. */
const FIELDS: { [code: string]: (n: string) => string } = {
  below_itself: () => m.field.belowItself(),
  published_below: () => m.field.publishedBelow(),
  const: () => m.field.enum(),
  enum: () => m.field.enum(),
  exclusiveMaximum: (n) => m.field.lessThan({ n }),
  exclusiveMinimum: (n) => m.field.moreThan({ n }),
  file_type: () => m.field.fileType(),
  format: () => m.field.format(),
  maximum: (n) => m.field.maximum({ n }),
  maxItems: (n) => m.field.maxItems({ n }),
  maxLength: (n) => m.field.maxLength({ n }),
  minimum: (n) => m.field.minimum({ n }),
  minItems: (n) => m.field.minItems({ n }),
  minLength: (n) => m.field.minLength({ n }),
  multipleOf: (n) => m.field.multipleOf({ n }),
  name: () => m.field.name(),
  not_found: () => m.field.notFound(),
  pattern: () => m.field.format(),
  taken: () => m.field.taken(),
  too_early: () => m.field.tooEarly(),
  type: () => m.field.format(),
  uniqueItems: () => m.field.uniqueItems(),
  url: () => m.field.url(),
};

/** A failed request, in a sentence. */
export function saidError(error: { body?: unknown; detail?: string | null; message: string } | null | undefined): string {
  if (!error) return '';
  const own = ERRORS[String((error.body as { code?: unknown } | null | undefined)?.code ?? '')];
  return getLocale() != 'en' && own ? own() : error.detail || error.message;
}

/** One field's error. Its limit is the last number in the server's sentence. */
export function saidField(error: { code?: string | null; message?: string }): string {
  const own = FIELDS[error.code ?? ''];
  if (getLocale() != 'en' && own) return own(/(-?[\d.]*\d)\D*$/.exec(error.message ?? '')?.[1] ?? '');
  return error.message ?? m.say.notValid();
}
