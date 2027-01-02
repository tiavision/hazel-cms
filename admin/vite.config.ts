import { defineConfig } from 'vite';
import sinter from '@tiaforge-ui/sinter/vite';
import temper from '@tiaforge-ui/temper/vite';

// Every URL of the admin starts with this placeholder. The server replaces it with its base path
// (`""` or `/cms`) once at startup, in the HTML, the scripts and `_redirects`, so one build serves
// any mount point.
export const BASE = '/__hazel__';

export default defineConfig({
  base: `${BASE}/admin/`,
  // Committed and embedded into the binary by `include_dir!` (feature `admin-ui`).
  build: { outDir: '../crates/hazel-cms-http/admin-dist', emptyOutDir: true },
  plugins: [
    sinter({
      strict: true,
      libraries: ['@tiaforge-ui/sinter-markdown', '@tiavision/sinter-richtext', '@tiavision/sinter-alloy'],
      apis: {
        cms: {
          base: BASE,
          openapi: 'specs/admin.json',
          // State-changing requests with the session cookie need this header (CSRF).
          headers: { 'X-CMS-Request': '1' },
          operations: {
            'GET /auth/providers': { type: 'Providers' },
            'POST /auth/logout': { type: 'Logout' },
          },
        },
      },
    }),
    // temper's icon set plus src/icons: `grip-vertical`, the handle of sinter-alloy's sortable, and `key` (both Lucide, ISC).
    temper({ icons: { dir: 'src/icons', lucide: false } }),
    // sinter puts the packages several pages use in one chunk that every page loads. The Markdown editor (most of it
    // ProseMirror) gets its own: only an entry's page needs it.
    {
      name: 'cms:editor-chunk',
      config: () => ({
        build: {
          rollupOptions: {
            output: {
              codeSplitting: {
                groups: [
                  {
                    name: 'editor',
                    priority: 5,
                    // what it shares with the other pages (sinter's runtime) stays in the shared chunk
                    includeDependenciesRecursively: false,
                    test: /[\\/]node_modules[\\/](?:prosemirror-|orderedmap|w3c-keyname|rope-sequence|@tiaforge-ui[\\/]sinter-markdown|@tiavision[\\/]sinter-richtext[\\/]sinter[\\/](?:(?:components|visual)[\\/]|(?:caret|dock|files|flag|menu|reveal|roving)\.))/,
                  },
                ],
              },
            },
          },
        },
      }),
    },
  ],
  // One sinter for the app and its libraries.
  resolve: { dedupe: ['@tiaforge-ui/sinter', '@tiaforge-ui/temper'] },
  server: {
    // `hazel-cms serve` on :8080 with an empty base path.
    proxy: Object.fromEntries(
      ['/admin/api', '/auth', '/media'].map((p) => [
        `${BASE}${p}`,
        { target: 'http://127.0.0.1:8080', ws: true, rewrite: (path: string) => path.slice(BASE.length) },
      ]),
    ),
  },
});
