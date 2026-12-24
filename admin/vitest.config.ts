import { defineConfig } from 'vitest/config';

// Unit tests only; the browser tests (e2e/) have their own config.
export default defineConfig({ test: { include: ['test/**/*.test.ts'] } });
