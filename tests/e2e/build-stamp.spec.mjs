import { test, expect } from '@playwright/test';

// The service worker decides "is this a new deploy?" by comparing the build
// stamp the server publishes, not the shell HTML. The HTML only changes when
// the markup does, so the 2026-12-08 release — which touched only style.css —
// left every cached worker on the previous shell and the shipped fix looked
// reverted. These assertions pin the contract the worker depends on.
test('the server publishes a build stamp the worker can compare', async ({ request }) => {
  const response = await request.get('/api/build');
  expect(response.status()).toBe(200);
  const body = await response.json();
  expect(typeof body.build).toBe('string');
  expect(body.build.length).toBeGreaterThan(0);
  // Stable for the same served files: a reload must not look like a deploy.
  const again = await request.get('/api/build');
  expect((await again.json()).build).toBe(body.build);
});

test('the shell worker compares the build stamp instead of the HTML', async ({ request }) => {
  const worker = await request.get('/sw.js');
  expect(worker.status()).toBe(200);
  const source = await worker.text();
  expect(source).toContain('/api/build');
  // The old behaviour fetched "/" and compared bytes; that is what missed a CSS
  // only release. A worker that still does that cannot detect the next one.
  expect(source).toContain('servedBuild');
  expect(source).toContain('BUILD_STAMP_KEY');
  // The byte comparison may survive only as the fallback for a host from before
  // the stamp existed; it must not be the primary decision.
  const check = source.slice(source.indexOf('async function checkForDeploy'));
  expect(check.indexOf('servedBuild()')).toBeLessThan(check.indexOf('sameBytes('));
});
