import { defineConfig } from 'vite';
import sinter from '@tiaforge-ui/sinter/vite';
import temper from '@tiaforge-ui/temper/vite';
import { hazelSpec, SPEC } from './dev/hazel-spec.ts';

const HAZEL = process.env.HAZEL_URL ?? 'http://127.0.0.1:8080';

export default defineConfig({
  plugins: [
    hazelSpec(HAZEL),
    sinter({
      strict: true,
      libraries: ['@tiaforge-ui/sinter-markdown'],
      // Every address and field the pages use is checked against hazel's own description of its API.
      apis: { hazel: { base: '', openapi: SPEC } },
      // hazel makes the sizes of a picture; sinter asks for the one that fits the screen.
      images: {
        remote: {
          url: '/img?url={url}&w={w}&q={q}',
          cover: '/img?url={url}&w={w}&h={h}&fit=cover&q={q}',
          origins: ['self'],
        },
      },
    }),
    temper({ prune: true }),
  ],
  server: {
    port: 5173,
    strictPort: true, // hazel's sign-in comes back to this address (dev/hazel-cms.toml)
    // The site and hazel share one address, here and online. `ws`: people who edit together see each other type.
    proxy: Object.fromEntries(['/api', '/media', '/img', '/admin', '/auth'].map((path) => [path, { target: HAZEL, ws: path == '/admin' }])),
  },
});
