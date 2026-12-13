import { test, expect } from '@playwright/test';

// Synthetic browser contracts, distinct from Python/Rust API or OS acceptance.
test.beforeEach(async ({ page }) => {
  await page.route('**/api/**', async route => {
    const path = new URL(route.request().url()).pathname;
    const responses = {
      '/api/owner/session': { authenticated: true, username: 'fixture-owner', csrf: 'fixture-csrf' },
      '/api/nas/lan': { available: true, enabled: false, running: false, address: '192.168.1.8', port: 8766, url: 'http://192.168.1.8:8766/', firewall_open: false, reason: '' },
      '/api/fs/list': { path: '/', parent: '/', entries: [], total: 0, private: true },
      '/api/metrics': {
        supported: true, sampled_at: 1700000000,
        cpu: { usage_percent: 12, logical_cores: 4 },
        memory: { total: 8589934592, used: 2147483648, available: 6442450944, percent: 25 },
        storage: { total: 107374182400, used: 21474836480, free: 85899345920, percent: 20 },
        storage_devices: [], system: { hostname: 'synthetic-guest', os: 'Debian fixture' },
      },
      '/api/apps': { available: true, total: 0, apps: [] },
      '/api/processes': { available: true, total: 0, processes: [] },
      '/api/services': { available: true, total: 0, services: [] },
      '/api/files': { available: false, installed: false, reason: 'Synthetic files unavailable' },
      '/api/vpn': { available: false, wireguard: { state: 'Unavailable' }, tailscale: { state: 'Unavailable' } },
      '/api/private-service-ports': { ports: [] },
    };
    await route.fulfill({ contentType: 'application/json', body: JSON.stringify(responses[path] ?? {}) });
  });
});

test('slow collectors cannot overlap when refresh triggers arrive together', async ({ page }) => {
  const active = new Map(), peaks = new Map();
  let release;
  const barrier = new Promise(resolve => { release = resolve; });
  const paths = ['/api/metrics', '/api/vpn', '/api/services'];
  await page.route('**/api/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (!paths.includes(path)) return route.fallback();
    active.set(path, (active.get(path) || 0) + 1);
    peaks.set(path, Math.max(peaks.get(path) || 0, active.get(path)));
    await barrier;
    active.set(path, active.get(path) - 1);
    return route.fallback();
  });
  await page.goto('/#/home');
  await expect.poll(() => active.get('/api/metrics') === 1).toBe(true);
  await page.evaluate(()=>{location.hash='/services';});
  await expect.poll(() => active.get('/api/services') === 1).toBe(true);
  await page.evaluate(()=>{location.hash='/network';});
  await expect.poll(() => active.get('/api/vpn') === 1).toBe(true);
  await page.evaluate(() => {
    for (let i = 0; i < 4; i++) {
      window.dispatchEvent(new CustomEvent('ts-owner-session', { detail: true }));
      window.dispatchEvent(new CustomEvent('metrics-refresh-change', { detail: 5000 }));
    }
  });
  // A browser task barrier lets every event-triggered request reach interception.
  await page.evaluate(() => new Promise(resolve => setTimeout(resolve, 100)));
  release();
  await expect.poll(() => [...active.values()].every(value => value === 0)).toBe(true);
  expect(Object.fromEntries(peaks)).toEqual(Object.fromEntries(paths.map(path => [path, 1])));
});

test('360px keyboard navigation enters, cycles, closes and restores focus', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  await page.setViewportSize({ width: 360, height: 812 });
  await page.goto('/#/home');
  const menu = page.getByRole('button', { name: 'Open navigation' });
  await expect(page.locator('#sidebar')).toHaveJSProperty('inert', true);
  await page.keyboard.press('Tab');
  await expect(menu).toBeFocused();
  await page.keyboard.press('Enter');
  const home = page.getByRole('link', { name: 'Home', exact: true });
  await expect(home).toBeFocused();
  await page.keyboard.press('Shift+Tab');
  await expect(page.getByRole('navigation', { name: 'Workspace pages' }).getByRole('link', { name: 'Settings' })).toBeFocused();
  await page.keyboard.press('Tab');
  await expect(home).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(menu).toBeFocused();
  await expect(menu).toHaveAttribute('aria-expanded', 'false');
  await page.keyboard.press('Enter');
  // Nine nav entries: Home is focused on open, so Storage is the sixth Tab.
  for (let i = 0; i < 6; i++) await page.keyboard.press('Tab');
  await expect(page.getByRole('link', { name: 'Storage', exact: true })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('heading', { name: 'Storage', exact: true })).toBeVisible();
  await expect(menu).toBeFocused();
  await expect(page.locator('#sidebar')).toHaveJSProperty('inert', true);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(360);
  expect(errors).toEqual([]);
});

test('representative dark/light desktop and 360px states retain layout evidence', async ({ page }, testInfo) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  for (const width of [360, 1440]) {
    await page.setViewportSize({ width, height: 900 });
    await page.goto('/#/home');
    await expect(page.locator('#connection-label')).toHaveText('Connected');
    await expect(page.getByRole('heading', { name: 'Home', exact: true })).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
    await testInfo.attach('home-dark-' + width, { body: await page.screenshot({ fullPage: true }), contentType: 'image/png' });
  }
  await page.goto('/#/settings');
  const theme = page.getByRole('combobox', { name: 'Theme', exact: true });
  await expect(theme).toHaveAccessibleName('Theme');
  await theme.selectOption('light');
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');
  await testInfo.attach('settings-light-desktop', { body: await page.screenshot({ fullPage: true }), contentType: 'image/png' });
  await page.goto('/#/files');
  await expect(page.locator('#nas-browser')).toContainText('This folder is empty.');
  await expect(page.locator('#nas-browser')).toContainText('Private · server confirmed');
  await expect(page.locator('#nas-browser .file-grid')).toBeVisible();
  await page.goto('/#/storage');
  await expect(page.getByRole('heading', { name: 'Storage', exact: true })).toBeVisible();
  // Icons are the default surface in both areas; the table is one switch away.
  await expect(page.locator('#host-browser .file-grid')).toBeVisible();
  await expect(page.locator('#host-browser .product-list-wrap')).toBeHidden();
  // A long listing scrolls inside its own box instead of stretching the page.
  const scroller = page.locator('#host-browser .file-scroll');
  await expect(scroller).toBeVisible();
  const boxes = await scroller.evaluate(node => ({ scroll: node.scrollHeight, client: node.clientHeight, doc: document.body.scrollHeight, win: window.innerHeight }));
  // The box is bounded by the viewport, whatever the folder holds; when the
  // listing overflows it scrolls in place instead of lengthening the page.
  expect(boxes.client).toBeLessThanOrEqual(boxes.win);
  expect(boxes.doc).toBeLessThanOrEqual(boxes.win + 60);
  if (boxes.scroll > boxes.client) {
    await scroller.evaluate(node => { node.scrollTop = 300; });
    await expect.poll(() => scroller.evaluate(node => node.scrollTop)).toBeGreaterThan(0);
  }
  await expect(page.locator('#host-browser [data-view-mode="list"]')).toHaveAttribute('aria-pressed', 'false');
  await page.locator('#host-browser [data-view-mode="list"]').click();
  await expect(page.locator('#host-browser .product-list')).toBeVisible();
  await expect(page.locator('#host-browser .product-side')).toBeVisible();
  await expect(page.locator('#host-browser [data-view-mode="list"]')).toHaveAttribute('aria-pressed', 'true');
  // The choice survives a reload, because a table is a working preference.
  await page.reload();
  await expect(page.locator('#host-browser .product-list')).toBeVisible();
  await page.locator('#host-browser [data-view-mode="grid"]').click();
  await expect(page.locator('#host-browser .file-grid')).toBeVisible();
  expect(errors).toEqual([]);
});

test('application save reports loading, error, retained input and retry success', async ({ page }) => {
  const errors = [];
  const consoleErrors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') consoleErrors.push(message); });
  let release;
  let attempts = 0;
  await page.route('**/api/apps', async route => {
    if (route.request().method() !== 'POST') return route.fallback();
    attempts++;
    if (attempts === 1) {
      await new Promise(resolve => { release = resolve; });
      return route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ error: 'Synthetic retryable failure' }) });
    }
    const body = route.request().postDataJSON();
    expect(body.app.name).toBe('Retry fixture');
    await route.fulfill({ contentType: 'application/json', body: JSON.stringify({
      available: true, total: 1, apps: [{ ...body.app, status: 'unavailable' }],
    }) });
  });
  await page.goto('/#/settings');
  await page.locator('#app-form input[name="name"]').fill('Retry fixture');
  await page.locator('#app-form input[name="url"]').fill('https://fixture.invalid/');
  const save = page.getByRole('button', { name: 'Add application', exact: true });
  const status = page.locator('#app-form-status');
  await expect(status).toHaveAttribute('role', 'status');
  await expect(status).toHaveAttribute('aria-live', 'polite');
  await save.click();
  await expect(status).toHaveText('Saving…');
  await expect(save).toBeDisabled();
  await expect.poll(() => typeof release).toBe('function');
  release();
  await expect(status).toHaveText('Synthetic retryable failure');
  await expect(page.locator('#app-form input[name="name"]')).toHaveValue('Retry fixture');
  await expect(save).toBeEnabled();
  await save.click();
  await expect(status).toHaveText('Saved.');
  await expect(page.locator('#app-registry-list')).toContainText('Retry fixture');
  expect(attempts).toBe(2);
  expect(errors).toEqual([]);
  // The single injected 503 is expected; all other browser errors fail the test.
  expect(consoleErrors.every(message => new URL(message.location().url).pathname === '/api/apps' && message.text().includes('503'))).toBe(true);
});

test('fan percentage, firewall status and app service controls render from live payloads', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.route('**/api/metrics', route => route.fulfill({
    contentType: 'application/json',
    body: JSON.stringify({
      supported: true, sampled_at: 1700000000,
      cpu: { usage_percent: 12, logical_cores: 4 },
      memory: { total: 8589934592, used: 2147483648, available: 6442450944, percent: 25 },
      storage: { total: 107374182400, used: 21474836480, free: 85899345920, percent: 20 },
      storage_devices: [], system: { hostname: 'fixture', os: 'Debian fixture' },
      fans: {
        available: true, max_rpm: 2000, count: 1, cap_rpm: 4000, percent: 50,
        measurement: 'Fan tachometer',
        fans: [{ label: 'CPU Fan', rpm: 2000, cap_rpm: 4000, percent: 50, sensor: 'hwmon2' }],
      },
    }),
  }));
  await page.goto('/#/home');
  const fans = page.locator('.metric-card[data-metric="fans"]');
  await expect(fans.locator('#fans-value')).toHaveText('50%');
  await expect(fans.locator('#fans-note')).toContainText('2000 RPM');
  await expect(fans.locator('#fans-note')).toContainText('CPU Fan 50%');
  await expect.poll(() => fans.locator('#fans-bar').evaluate(bar => bar.style.width)).not.toBe('');
  await expect(fans.locator('#fans-bar-wrap')).not.toHaveClass(/muted/);

  // A driver without a rated ceiling must not be reported as 100%.
  await page.route('**/api/metrics', route => route.fulfill({
    contentType: 'application/json',
    body: JSON.stringify({
      supported: true, sampled_at: 1700000000,
      cpu: { usage_percent: 12, logical_cores: 4 },
      memory: { total: 8589934592, used: 2147483648, available: 6442450944, percent: 25 },
      storage: { total: 107374182400, used: 21474836480, free: 85899345920, percent: 20 },
      fans: { available: true, max_rpm: 1500, count: 1, cap_rpm: null, percent: null, fans: [{ label: 'Case Fan', rpm: 1500, cap_rpm: null, percent: null, sensor: 'hwmon9' }] },
    }),
  }));
  await page.reload();
  await expect(fans.locator('#fans-value')).toHaveText('1500 RPM');
  await expect(fans.locator('#fans-bar-wrap')).toHaveClass(/muted/);

  await page.route('**/api/apps', route => route.fulfill({
    contentType: 'application/json',
    body: JSON.stringify({ available: true, total: 1, apps: [{ name: 'LiteLLM Gateway', category: 'AI', url: 'http://127.0.0.1:4000/', description: 'Proxy', status: 'available', service: 'huou07-litellm-proxy.service', unit: 'huou07-litellm-proxy.service', service_state: 'active' }] }),
  }));
  const serviceCalls = [];
  await page.route('**/api/apps/service', route => {
    serviceCalls.push({ body: route.request().postDataJSON(), csrf: route.request().headers()['x-ts-csrf'] });
    return route.fulfill({ json: { available: true, app: 'LiteLLM Gateway', unit: 'huou07-litellm-proxy.service', action: 'restart', state: 'active' } });
  });
  await page.goto('/#/apps');
  const card = page.locator('.app-card').filter({ hasText: 'LiteLLM Gateway' });
  await expect(card.locator('.app-service-controls')).toBeVisible();
  await expect(card.locator('.app-service-button')).toHaveCount(3);
  await expect(card.getByRole('button', { name: 'Stop LiteLLM Gateway', exact: true })).toBeEnabled();
  await expect(card.getByRole('button', { name: 'Start LiteLLM Gateway', exact: true })).toBeDisabled();
  await card.getByRole('button', { name: 'Restart LiteLLM Gateway', exact: true }).click();
  await expect.poll(() => serviceCalls.length).toBe(1);
  expect(serviceCalls[0]).toMatchObject({ body: { name: 'LiteLLM Gateway', action: 'restart' }, csrf: 'fixture-csrf' });

  // An app resolved by the port it listens on has the same controls, which is
  // how a registry entry without a `service` field still gets them.
  await page.route('**/api/apps', route => route.fulfill({
    contentType: 'application/json',
    body: JSON.stringify({ available: true, total: 1, apps: [{ name: 'WireGuard Easy', category: 'Network', url: 'http://127.0.0.1:51821/', description: 'VPN', status: 'available', unit: 'kiri-wg-easy.service', service_state: 'inactive' }] }),
  }));
  await page.goto('/#/apps');
  const vpnCard = page.locator('.app-card').filter({ hasText: 'WireGuard Easy' });
  await expect(vpnCard.locator('.app-unit')).toHaveText('inactive');
  await expect(vpnCard.getByRole('button', { name: 'Start WireGuard Easy', exact: true })).toBeEnabled();
  await expect(vpnCard.getByRole('button', { name: 'Stop WireGuard Easy', exact: true })).toBeDisabled();

  // An app with no resolvable unit says why instead of showing a dead control.
  await page.route('**/api/apps', route => route.fulfill({
    contentType: 'application/json',
    body: JSON.stringify({ available: true, total: 1, apps: [{ name: 'Cockpit Files', category: 'Files', url: 'http://127.0.0.1:9090/', description: 'Files', status: 'available', unit: null, service_state: null }] }),
  }));
  await page.reload();
  const plainCard = page.locator('.app-card').filter({ hasText: 'Cockpit Files' });
  await expect(plainCard.locator('.app-service-button')).toHaveCount(0);
  await expect(plainCard.locator('.app-no-service')).toContainText('No systemd unit attached');

  await page.route('**/api/firewall', route => route.fulfill({
    contentType: 'application/json',
    body: JSON.stringify({ available: true, active: true, enabled: true, logging: 'on (low)', default_incoming: 'deny', default_outgoing: 'allow', default_routed: 'deny', sampled_at: 1700000000, rule_count: 1, rules: [{ to: '8765/tcp on wg0', action: 'ALLOW IN', from: 'Anywhere', comment: 'private app access' }] }),
  }));
  await page.goto('/#/permissions');
  await expect(page.locator('#firewall-state')).toHaveText('Active');
  await expect(page.locator('#firewall-incoming')).toHaveText('deny');
  await expect(page.locator('#firewall-badge')).toHaveText('Active');
  await expect(page.locator('#firewall-rules .firewall-rule')).toHaveCount(1);
  await expect(page.locator('#firewall-rules')).toContainText('8765/tcp on wg0');

  // An unreadable firewall is reported as unreadable, never as inactive.
  await page.route('**/api/firewall', route => route.fulfill({
    contentType: 'application/json',
    body: JSON.stringify({ available: false, enabled: true, reason: 'The firewall is not readable from the dashboard account.' }),
  }));
  await page.reload();
  await expect(page.locator('#firewall-state')).toHaveText('Not readable');
  await expect(page.locator('#firewall-badge')).toHaveText('Unavailable');
  await expect(page.locator('#firewall-rules')).toContainText('not readable');
  expect(errors).toEqual([]);
});

test('graphics engine rows stay inside their panel at every width', async ({ page }) => {
  // The owner reported the four engine bars overflowing the Graphics panel. The
  // row is a grid with no fixed floors, so an engine name, its bar and its
  // percentage always fit; a long name ellipsizes and keeps the full text in a
  // title. This contract fails on the old fixed-width columns at 820 px and below.
  await page.route('**/api/metrics', route => route.fulfill({
    contentType: 'application/json',
    body: JSON.stringify({
      supported: true, sampled_at: 1700000000,
      cpu: { usage_percent: 12, logical_cores: 4 },
      memory: { total: 8589934592, used: 2147483648, available: 6442450944, percent: 25 },
      storage: { total: 107374182400, used: 21474836480, free: 85899345920, percent: 20 },
      system: { hostname: 'fixture', os: 'Debian fixture' }, storage_devices: [],
      gpu: {
        available: true, model: 'Intel Arc Graphics', usage_percent: 47.5, measurement: 'Busiest GPU engine',
        engines: { 'Render/3D/0': 47.5, 'Blitter/0': 12.25, 'Video/0': 3.5, 'VideoDecodeEnhanceEngineForHEVC/0': 100 },
      },
    }),
  }));
  for (const width of [1440, 1100, 820, 700, 390]) {
    await page.setViewportSize({ width, height: 900 });
    await page.goto('/#/home');
    await expect(page.locator('.gpu-engine-row')).toHaveCount(4);
    const escapes = await page.evaluate(() => {
      const bad = [];
      for (const row of document.querySelectorAll('.gpu-engine-row')) {
        const box = row.getBoundingClientRect();
        for (const part of row.children) {
          const child = part.getBoundingClientRect();
          if (child.right > box.right + 1 || child.left < box.left - 1) bad.push(part.tagName);
        }
      }
      return bad;
    });
    expect(escapes).toEqual([]);
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  }
  const long = page.locator('.gpu-engine-row > span').first();
  expect(await long.getAttribute('title')).toBe('VideoDecodeEnhanceEngineForHEVC/0');
});

test('the dashboard fits a phone screen without a scroll', async ({ page }) => {
  // The owner asked for a dashboard that can be read whole, not a document that
  // becomes a scroll on a phone.
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/home');
  await expect(page.locator('#page-home .metric-grid .metric-card')).toHaveCount(8);
  await expect.poll(() => page.evaluate(() => document.body.scrollHeight <= window.innerHeight)).toBe(true);
  // Every metric card is still visible: fitting is not hiding.
  await expect(page.locator('#page-home .metric-card:visible')).toHaveCount(8);
  // The file surfaces keep their items inside the viewport too.
  await page.goto('/#/storage');
  await expect.poll(() => page.evaluate(() => document.body.scrollHeight <= window.innerHeight)).toBe(true);
});

test('the NAS LAN switch publishes one address, stays off by default and explains a refused change', async ({ page }) => {
  let enabled = false;
  const posts = [];
  await page.route('**/api/nas/lan', async route => {
    if (route.request().method() === 'POST') {
      posts.push(route.request().postDataJSON());
      const wanted = route.request().postDataJSON().enabled;
      if (wanted) enabled = true;
      else enabled = false;
      return route.fulfill({
        json: { available: true, enabled, running: enabled, address: '192.168.1.8', port: 8766, url: enabled ? 'http://192.168.1.8:8766/' : null, firewall_open: enabled, reason: '' },
      });
    }
    return route.fulfill({
      json: { available: true, enabled, running: enabled, address: '192.168.1.8', port: 8766, url: enabled ? 'http://192.168.1.8:8766/' : null, firewall_open: enabled, reason: '' },
    });
  });
  await page.goto('/#/files');
  const toggle = page.locator('#nas-lan-toggle');
  const address = page.locator('#nas-lan-address');
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  await expect(toggle).toHaveText('Share on LAN');
  await expect(address).toBeHidden();
  // The badge states the promise: while sharing, the LAN still means signing in.
  await expect(page.locator('#nas-badge')).toHaveText('Private · owner only');
  await toggle.click();
  await expect.poll(() => posts.at(-1)).toEqual({ enabled: true });
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  await expect(toggle).toHaveText('LAN sharing on');
  await expect(address).toHaveText('http://192.168.1.8:8766/');
  await expect(page.locator('#nas-badge')).toHaveText('Private · sign-in required on LAN');
  // Turning it off takes the address away instead of leaving a dead URL.
  await toggle.click();
  await expect.poll(() => posts.at(-1)).toEqual({ enabled: false });
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  await expect(address).toBeHidden();

  // A refusal is reported in place of the address, never as a silent no-op.
  await page.unroute('**/api/nas/lan');
  await page.route('**/api/nas/lan', route => route.request().method() === 'POST'
    ? route.fulfill({ status: 400, json: { error: 'The firewall could not be updated from this account' } })
    : route.fulfill({ json: { available: true, enabled: false, running: false, address: '192.168.1.8', port: 8766, url: null, firewall_open: false, reason: '' } }));
  await toggle.click();
  await expect(address).toContainText('could not be updated');
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
});

test('the terminal appears without a reconnect tap once the owner signs in on that page', async ({ page }) => {
  // The regression this guards: the page loaded signed out, so the first session
  // answer stayed `null` and only the Reconnect button could open a shell.
  let authenticated = false;
  const issued = [];
  let csrf = '';
  await page.route('**/api/owner/login', route => { csrf = 'signed-in-csrf'; return route.fulfill({ json: { csrf } }); });
  await page.route('**/api/owner/session', route => route.fulfill({
    json: authenticated ? { authenticated: true, username: 'fixture-owner', csrf } : { authenticated: false },
  }));
  await page.route('**/api/terminal/ticket', route => { issued.push(Date.now()); return route.fulfill({ json: { ticket: 'y'.repeat(64), expires_in: 60 } }); });
  await page.routeWebSocket(/\/api\/terminal\/socket/, socket => {
    setTimeout(() => socket.send(Buffer.from('after-sign-in$ ')), 50);
  });
  await page.goto('/#/ssh');
  await expect(page.locator('#terminal-state')).toHaveText('Sign in to open a shell');
  const login = page.getByRole('dialog', { name: 'Owner sign in' });
  await login.getByLabel('Username').fill('fixture-owner');
  await login.getByLabel('Password').fill('fixture-password');
  authenticated = true;
  await login.getByRole('button', { name: 'Sign in', exact: true }).click();
  // No tap on Reconnect: the shell opens because the live session, not the
  // page-load snapshot, is what the terminal checks.
  await expect(page.locator('#terminal-state')).toHaveText('Connected');
  await expect.poll(() => issued.length).toBeGreaterThan(0);
  await expect.poll(() => page.locator('#terminal-surface .xterm-rows').innerText()).toContain('after-sign-in$');
});

test('terminal opens xterm, sends one frame per keystroke batch and closes on sign out', async ({ page }) => {
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const sent = [];
  await page.route('**/api/terminal/ticket', route => route.fulfill({ json: { ticket: 'x'.repeat(64), expires_in: 60 } }));
  await page.routeWebSocket(/\/api\/terminal\/socket/, socket => {
    socket.onMessage(message => sent.push(String(message)));
    setTimeout(() => socket.send(Buffer.from('turtle-prompt$ ')), 50);
  });
  // Exactly one ticket is requested: opening the tab does not double-connect.
  const tickets = [];
  page.on('request', request => { if (request.url().includes('/api/terminal/ticket')) tickets.push(request.url()); });
  await page.goto('/#/ssh');
  // Opening the tab is the whole gesture: no intermediate "Open terminal" step.
  await expect(page.locator('#terminal-open')).toHaveCount(0);
  await expect(page.locator('#terminal-host')).toBeVisible();
  await expect(page.locator('#terminal-state')).toHaveText('Connected');
  await expect.poll(() => tickets.length).toBe(1);
  await expect.poll(() => page.locator('#terminal-surface .xterm-rows').innerText()).toContain('turtle-prompt$');

  // A typed run and a paste both leave as JSON input frames, not raw bytes.
  await page.locator('#terminal-surface').click();
  await page.keyboard.type('echo hi');
  // Keystrokes are coalesced, so assert on everything that arrived, not on a
  // single frame.
  const typed = () => sent.filter(frame => frame.includes('"input"')).map(frame => JSON.parse(frame).data).join('');
  await expect.poll(typed).toContain('echo hi');
  // Every client frame is JSON: binary keystrokes never reach the server raw.
  for (const frame of sent) JSON.parse(frame);

  // The Ctrl key latches, so the next letter becomes a control code.
  sent.length = 0;
  await page.getByRole('button', { name: 'Ctrl', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Ctrl', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await page.getByRole('button', { name: '^C', exact: true }).click();
  await expect.poll(() => sent.join('')).toContain('\\u0003');

  // The cursor block must actually render and blink: xterm builds that CSS at
  // runtime, and the dashboard CSP blocks inline <style>, so a missing mirror
  // shows up as a transparent cursor with no animation and no colours.
  const cursor = page.locator('#terminal-surface .xterm-cursor');
  await expect(cursor).toHaveCount(1);
  await expect
    .poll(() => cursor.evaluate(node => getComputedStyle(node).animationName))
    .not.toBe('none');
  await expect
    .poll(() => cursor.evaluate(node => getComputedStyle(node).backgroundColor))
    .not.toBe('rgba(0, 0, 0, 0)');
  // The monospace family arrives with the same sheet.
  await expect
    .poll(() => page.locator('#terminal-surface .xterm-rows').evaluate(node => getComputedStyle(node).fontFamily))
    .toContain('monospace');

  // Dragging over the grid selects and raises the selection toolbar.
  const row = await page.locator('#terminal-surface .xterm-rows > div').first().boundingBox();
  await page.mouse.move(row.x + 2, row.y + row.height / 2);
  await page.mouse.down();
  await page.mouse.move(row.x + 90, row.y + row.height / 2, { steps: 8 });
  await page.mouse.up();
  const selectionBar = page.locator('.selection-bar');
  await expect(selectionBar).toBeVisible();
  await expect(selectionBar.getByRole('button')).toHaveText(['Copy', 'Paste', 'All', 'Clear']);
  await expect
    .poll(() => page.locator('#terminal-surface .xterm-selection div').first().evaluate(node => getComputedStyle(node).backgroundColor))
    .not.toBe('rgba(0, 0, 0, 0)');
  // Clear drops the highlight and the toolbar.
  await selectionBar.getByRole('button', { name: 'Clear', exact: true }).click();
  await expect(selectionBar).toBeHidden();

  // Vertical movement is continuous, not one row per wheel event. xterm's own
  // handler is stopped in the capture phase; ours moves the view by the pixel
  // distance a native list would travel and keeps the sub-row remainder, so the
  // content follows a slow wheel instead of stepping a whole row at a time.
  await page.setViewportSize({ width: 1000, height: 700 });
  await expect
    .poll(() => page.evaluate(() => document.getElementById('terminal-surface').querySelector('.xterm-rows').getBoundingClientRect().width))
    .toBeGreaterThan(0);
  const viewport = () => page.evaluate(() => {
    const terminal = window.__tsTerminal;
    const buffer = terminal.buffer.active;
    const screen = document.getElementById('terminal-surface').querySelector('.xterm-screen');
    return { top: buffer.viewportY, floor: buffer.baseY, shift: screen.style.transform || '' };
  });
  await page.evaluate(() => {
    const terminal = window.__tsTerminal;
    for (let line = 0; line < 400; line += 1) terminal.write(`scrollback line ${line}\r\n`);
  });
  await expect.poll(async () => (await viewport()).floor).toBeGreaterThan(50);
  await expect.poll(async () => (await viewport()).top).toBe((await viewport()).floor);
  const grid = await page.locator('#terminal-surface .xterm-screen').boundingBox();
  const wheelAt = async delta => {
    await page.mouse.move(grid.x + grid.width / 2, grid.y + grid.height / 2);
    await page.mouse.wheel(0, delta);
  };
  const before = (await viewport()).top;
  await wheelAt(-100);
  await expect.poll(async () => (await viewport()).top).toBeLessThan(before);
  const farther = (await viewport()).top;
  await wheelAt(-100);
  await expect.poll(async () => (await viewport()).top).toBeLessThan(farther);
  // Down again, and the view has to come back without a leftover shift.
  await wheelAt(400);
  await wheelAt(400);
  await expect.poll(async () => (await viewport()).shift).toBe('');
  await expect.poll(async () => (await viewport()).top).toBeGreaterThan(farther);

  // The owner reported two things in sequence: first a light up-and-down judder,
  // then that the fix stepped a whole row at a time instead of moving
  // continuously. The judder came from the sub-row shift being measured against
  // the row the code *intended* to show rather than the row actually painted;
  // measuring it against `buffer.viewportY` removes the reversal and keeps the
  // sub-row motion. A terminal that rests on a whole row cannot be continuous —
  // it has to be allowed to stop half a row down, exactly like a native list.
  const slowRun = await page.evaluate(async () => {
    const term = window.__tsTerminal;
    const surface = document.querySelector('#terminal-surface');
    const shell = document.querySelector('.terminal-shell');
    const rows = surface.querySelector('.xterm-rows');
    const rowHeight = rows.getBoundingClientRect().height / term.rows;
    const base = shell.getBoundingClientRect().top;
    // Painted position: a row's own line number minus where it is drawn. Read
    // only from the DOM, so a buffer that has moved but not been repainted yet
    // cannot flatter the measurement.
    const visual = () => {
      for (const row of rows.children) {
        const match = /^L(\d+)$/.exec((row.textContent || '').trim());
        if (!match) continue;
        return Number(match[1]) - (row.getBoundingClientRect().top - base) / rowHeight;
      }
      return null;
    };
    const samples = [];
    let running = true;
    const loop = () => { if (!running) return; const value = visual(); if (value !== null) samples.push(value); requestAnimationFrame(loop); };
    requestAnimationFrame(loop);
    for (let index = 0; index < 400; index += 1) term.write(`L${index}\r\n`);
    await new Promise(resolve => setTimeout(resolve, 500));
    const start = samples.length ? samples[samples.length - 1] : visual();
    for (let notch = 0; notch < 30; notch += 1) {
      surface.dispatchEvent(new WheelEvent('wheel', { deltaY: -10, deltaMode: 0, bubbles: true, cancelable: true }));
      await new Promise(resolve => setTimeout(resolve, 45));
    }
    await new Promise(resolve => setTimeout(resolve, 400));
    running = false;
    const deltas = samples.slice(1).map((value, index) => value - samples[index]).filter(value => Math.abs(value) > 0.002);
    return { rowHeight, deltas, travel: start - samples[samples.length - 1] };
  });
  // `deltas` and `travel` are in rows, so a notch of 10 px on an 18 px row is
  // 0.55 rows. Thirty notches have to travel those 30 notches, not three rows.
  expect(slowRun.travel).toBeGreaterThan(10);
  expect(slowRun.deltas.length).toBeGreaterThan(10);
  // Never the wrong way. This is the judder the owner could feel, and it is the
  // reason the shift is anchored to the painted row.
  expect(slowRun.deltas.filter(delta => delta > 0.002)).toHaveLength(0);
  // Continuous, not one row at a time: every painted step is the 10 px the wheel
  // asked for, which is less than a whole 18 px row. A whole-row implementation
  // paints 18 px per notch and fails here even though it never reverses.
  const pixels = slowRun.deltas.map(delta => Math.abs(delta) * slowRun.rowHeight);
  expect(Math.max(...pixels)).toBeLessThan(16);
  expect(Math.min(...pixels)).toBeGreaterThan(4);
  expect(Math.min(...slowRun.deltas.map(Math.abs))).toBeGreaterThan(0.002);

  // The owner reported that a phone keyboard covers the row of terminal keys:
  // the Android keyboard takes the bottom of the screen without shrinking the
  // layout viewport, so Chrome reports the smaller area through
  // visualViewport only. The row has to be the bottom of the visible area, not
  // the bottom of the page.
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/ssh');
  await expect(page.locator('#terminal-state')).toHaveText('Connected');
  const beforeKeyboard = await page.evaluate(() => {
    const keys = document.querySelector('.terminal-keys').getBoundingClientRect();
    const button = document.querySelector('.terminal-keys button').getBoundingClientRect();
    return { bottom: keys.bottom, buttonHeight: button.height, shell: document.querySelector('.terminal-shell').getBoundingClientRect().height };
  });
  // The row is one line of compact keys, not two rows of 44 px buttons.
  expect(beforeKeyboard.buttonHeight).toBeLessThan(40);
  expect(beforeKeyboard.buttonHeight).toBeGreaterThanOrEqual(24);
  expect(beforeKeyboard.bottom).toBeLessThanOrEqual(844);
  await page.evaluate(async () => {
    // Both ways a phone reports a keyboard open: the visual viewport shrinks
    // (Safari), and with `interactive-widget=resizes-content` the layout
    // viewport shrinks with it (Chrome). A fake that shrank only one of them
    // would not be the condition the owner reports.
    const keyboard = 480;
    const viewport = window.visualViewport;
    Object.defineProperty(viewport, 'height', { configurable: true, get: () => keyboard });
    Object.defineProperty(window, 'innerHeight', { configurable: true, get: () => keyboard });
    document.querySelector('#terminal-surface').querySelector('textarea')?.focus();
    window.__tsTerminal?.focus();
    viewport.dispatchEvent(new Event('resize'));
    await new Promise(resolve => setTimeout(resolve, 250));
  });
  const withKeyboard = await page.evaluate(() => {
    const shell = document.querySelector('.terminal-shell');
    const keys = shell.querySelector('.terminal-keys').getBoundingClientRect();
    const box = shell.getBoundingClientRect();
    return {
      bottom: keys.bottom,
      top: box.top,
      shellHeight: box.height,
      open: shell.classList.contains('keyboard-open'),
      docked: shell.classList.contains('docked'),
      position: getComputedStyle(shell).position,
      htmlLocked: document.documentElement.classList.contains('docked-active'),
      viewport: window.visualViewport.height,
    };
  });
  // The keys end above the keyboard, and the terminal above them still exists.
  expect(withKeyboard.open).toBe(true);
  // Docked, like the DSH composer: the whole shell is pinned to the visual
  // viewport, so its bottom edge is the keyboard's top edge. Sizing the shell
  // in flow would have left the top of the page scrolled and the bar clipped.
  expect(withKeyboard.docked).toBe(true);
  expect(withKeyboard.position).toBe('fixed');
  expect(withKeyboard.htmlLocked).toBe(true);
  expect(withKeyboard.top).toBe(0);
  expect(withKeyboard.shellHeight).toBe(withKeyboard.viewport);
  expect(withKeyboard.bottom).toBeLessThanOrEqual(withKeyboard.viewport);
  // A few pixels of margin and border sit below the row; more than a row of
  // slack would mean the terminal gave away height it did not need to.
  expect(withKeyboard.bottom).toBeGreaterThan(withKeyboard.viewport - 24);

  // The terminal that is still usable is the point: the docking must leave real
  // rows behind, not just a visible key row.
  expect(await page.evaluate(() => window.__tsTerminal.rows)).toBeGreaterThan(8);

  // Releasing the keyboard returns the shell to the page. A dock that never
  // lets go would hide the dashboard behind a fixed terminal.
  await page.evaluate(async () => {
    const viewport = window.visualViewport;
    delete viewport.height;
    delete window.innerHeight;
    document.activeElement?.blur();
    viewport.dispatchEvent(new Event('resize'));
    await new Promise(resolve => setTimeout(resolve, 250));
  });
  const afterKeyboard = await page.evaluate(() => {
    const shell = document.querySelector('.terminal-shell');
    return {
      docked: shell.classList.contains('docked'),
      position: getComputedStyle(shell).position,
      htmlLocked: document.documentElement.classList.contains('docked-active'),
    };
  });
  expect(afterKeyboard.docked).toBe(false);
  expect(afterKeyboard.position).not.toBe('fixed');
  expect(afterKeyboard.htmlLocked).toBe(false);

  // Signing out ends the shell instead of leaving an orphaned session.
  await page.evaluate(() => window.dispatchEvent(new CustomEvent('ts-owner-session', { detail: false })));
  await expect(page.locator('#terminal-state')).toHaveText('Signed out');
  // The surface stays on the page; only the shell is gone.
  await expect(page.locator('#terminal-host')).toBeVisible();
  await expect(page.locator('#terminal-surface')).toBeVisible();
  expect(errors).toEqual([]);
});

// The owner types Vietnamese into the terminal and the characters jump. xterm
// forwards one input type, `insertText`; a phone keyboard's autocorrect arrives
// as `insertReplacementText`, and its delete key as `deleteContentBackward`
// without any keydown. Both used to be dropped, so the shell kept the old word
// and the keyboard's next composition resent the whole thing: duplicated,
// reordered text on screen.
test('the terminal forwards the corrections a soft keyboard makes', async ({ page }) => {
  const sent = [];
  await page.route('**/api/terminal/ticket', route => route.fulfill({ json: { ticket: 'k'.repeat(64), expires_in: 60 } }));
  await page.routeWebSocket(/\/api\/terminal\/socket/, socket => {
    socket.onMessage(message => sent.push(String(message)));
    setTimeout(() => socket.send(Buffer.from('turtle-prompt$ ')), 20);
  });
  await page.goto('/#/ssh');
  await expect(page.locator('#terminal-state')).toHaveText('Connected');
  await page.locator('#terminal-surface').click();

  const input = () => sent.filter(frame => frame.includes('"input"')).map(frame => JSON.parse(frame).data).join('');
  const correction = (inputType, data, value) => page.evaluate(({ inputType, data, value }) => {
    const area = window.__tsTerminal.textarea;
    area.focus();
    area.value = value;
    const event = new InputEvent('beforeinput', { inputType, data, bubbles: true, cancelable: true, composed: true });
    area.dispatchEvent(event);
    // A real keyboard inserts the replacement when nothing cancelled it.
    if (!event.defaultPrevented) {
      area.value = data ?? '';
      area.dispatchEvent(new InputEvent('input', { inputType, data, bubbles: true, composed: true }));
    }
  }, { inputType, data, value });

  // Autocorrect replaces the word the shell already has: backspaces, then the
  // replacement, the same bytes a physical Backspace sends.
  await correction('insertReplacementText', 'the', 'teh');
  await expect.poll(input).toBe('\x7f\x7f\x7fthe');

  // The soft keyboard's delete key has no keydown to cancel, so it has to be
  // forwarded from the beforeinput event alone.
  sent.length = 0;
  await correction('deleteContentBackward', null, 'ab');
  await expect.poll(input).toBe('\x7f');

  // A paste from the keyboard's own menu, which never fires a `paste` event.
  sent.length = 0;
  await correction('insertFromPaste', 'xin chào', '');
  await expect.poll(input).toBe('xin chào');

  // A composition sends nothing while the preedit is open, then the committed
  // text exactly once — never the preedit and its committed form both.
  sent.length = 0;
  await page.evaluate(() => {
    const area = window.__tsTerminal.textarea;
    area.value = '';
    area.dispatchEvent(new CompositionEvent('compositionstart', { data: '', bubbles: true }));
    area.value = 'viê';
    area.dispatchEvent(new CompositionEvent('compositionupdate', { data: 'viê', bubbles: true }));
  });
  await page.waitForTimeout(150);
  expect(input()).toBe('');
  await page.evaluate(() => {
    const area = window.__tsTerminal.textarea;
    area.value = 'việt';
    area.dispatchEvent(new CompositionEvent('compositionend', { data: 'việt', bubbles: true }));
  });
  await expect.poll(input).toBe('việt');
  // The scratch buffer is left empty, so the next composition starts at zero
  // instead of appending to a growing one.
  await expect.poll(() => page.evaluate(() => window.__tsTerminal.textarea.value)).toBe('');

  // A physical key still travels once: the keydown path already sent it, and the
  // matching insertText must not send it again.
  sent.length = 0;
  await page.keyboard.type('a b');
  await expect.poll(input).toBe('a b');
});
