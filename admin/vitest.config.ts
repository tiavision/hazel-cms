import { defineConfig } from 'vitest/config';

// Unit tests only; the browser tests (e2e/) have their own config. They hear the admin in English, unless they ask for
// German (test/texts.ts).
export default defineConfig({ test: { include: ['test/**/*.test.ts'], setupFiles: ['test/texts.ts'] } });
