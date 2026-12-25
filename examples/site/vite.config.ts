import { defineConfig } from 'vite';
import sinter from '@tiaforge-ui/sinter/vite';
import temper from '@tiaforge-ui/temper/vite';

// The CMS the site reads. In development, Vite forwards /api, /media and /img (and /admin and
// /auth, for people's own wikis) to it, so the site and the API share an origin; in production, serve the built site and the CMS behind one host the
// same way (see README.md).
const CMS = process.env.HAZEL_URL ?? 'http://127.0.0.1:8080';

export default defineConfig({
  plugins: [
    sinter({
      strict: true,
      libraries: ['@tiaforge-ui/sinter-markdown'],
      apis: {
        // `hazel-cms openapi --public > specs/public.json`: every path and field the pages use is
        // checked against it, so a model change that breaks the site fails `sinter check`.
        cms: {
          base: '',
          openapi: 'specs/public.json',
          // The reader's own wiki (my.html) comes from the admin API with their session. That spec
          // depends on the models an installation has, and so do the pages people make public (shared.html):
          // these four are typed in src/sinter.types.ts.
          operations: {
            'GET /admin/api/collections/notes/tree': { type: '{ items: MyTreePage[] }', query: ['published'] },
            'GET /admin/api/collections/notes/entries': { type: '{ items: MyDraft[] }', query: ['status', 'fields', 'limit'] },
            'GET /admin/api/collections/notes/by-path': { type: 'MyPage', query: ['path', 'md'] },
            'GET /api/v1/notes/{id}': { type: 'SharedPage', query: ['md'] },
          },
        },
      },
    }),
    temper(),
  ],
  server: {
    proxy: Object.fromEntries(['/api', '/media', '/img', '/admin', '/auth'].map((p) => [p, { target: CMS }])),
  },
});
