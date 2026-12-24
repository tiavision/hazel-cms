import { defineConfig } from 'vitest/config';

// The admin in Chromium against `cargo run -p hazel-cms --example host` (built first: see editor.test.ts).
export default defineConfig({ test: { include: ['e2e/**/*.test.ts'], testTimeout: 60_000, hookTimeout: 60_000 } });
