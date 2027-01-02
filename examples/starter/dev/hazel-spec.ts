// Keeps specs/hazel.json, hazel's description of its API, up to date while `npm run dev` runs: change a content type
// in the admin, and a moment later the pages are checked against its new fields. Commit the file, so that builds need
// no running hazel.
import { readFile, writeFile } from 'node:fs/promises';
import type { Plugin } from 'vite';

export const SPEC = 'specs/hazel.json';

export function hazelSpec(hazel: string): Plugin {
  return {
    name: 'hazel-spec',
    apply: 'serve',
    async configureServer(server) {
      const log = server.config.logger;
      let etag = '';
      let missing = false;

      async function look() {
        try {
          const response = await fetch(`${hazel}/api/v1/openapi.json`, { headers: { 'if-none-match': etag } });
          if (missing) log.info('hazel is back', { timestamp: true });
          missing = false;
          if (!response.ok) return;
          etag = response.headers.get('etag') ?? '';
          const text = JSON.stringify(await response.json(), null, 2) + '\n';
          if (text == (await readFile(SPEC, 'utf8').catch(() => ''))) return;
          await writeFile(SPEC, text);
          log.info(`the content types changed: updated ${SPEC}`, { timestamp: true });
        } catch {
          if (!missing) log.warn(`no answer from hazel at ${hazel}. Start it with: npm run setup`, { timestamp: true });
          missing = true;
        }
      }

      await look();
      const timer = setInterval(look, 2000);
      server.httpServer?.on('close', () => clearInterval(timer));
    },
  };
}
