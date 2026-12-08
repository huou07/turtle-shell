import { defineConfig } from '@playwright/test';

export default defineConfig({
  testDir: './tests/e2e',
  // The worker and the manifest are decided by the server that actually ships,
  // so the PWA contract runs against the Rust backend only; the Python lane
  // still checks that the same files exist and are typed correctly.
  // build-stamp.spec.mjs runs in both lanes: it only needs a served shell.
  testMatch: process.env.TS_E2E_BACKEND === 'rust'
    ? ['ux.spec.mjs', 'product.spec.mjs', 'rust-static.spec.mjs', 'pwa.spec.mjs', 'build-stamp.spec.mjs']
    : ['dashboard.spec.mjs', 'ux.spec.mjs', 'product.spec.mjs', 'build-stamp.spec.mjs'],
  timeout: 45000,
  expect: { timeout: 8000 },
  // Playwright clears outputDir before a run. A checkout can carry a
  // test-results/ owned by another account, so tools/acceptance.sh points the
  // local gate at a writable per-uid directory when that happens; CI keeps the
  // default path its browser-evidence artifact uploads.
  outputDir: process.env.TS_E2E_OUTPUT_DIR || 'test-results',
  workers: 1,
  reporter: process.env.CI ? [['list'], ['github']] : 'list',
  use: {
    baseURL: process.env.TS_E2E_BASE_URL,
    browserName: 'chromium',
    headless: true,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
    launchOptions: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH
      ? { executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH }
      : {},
  },
});
