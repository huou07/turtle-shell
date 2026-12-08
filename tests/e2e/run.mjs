import { spawn, spawnSync } from 'node:child_process';
import { createServer } from 'node:net';
import { mkdtempSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const temp = mkdtempSync(join(tmpdir(), 'turtle-shell-e2e-'));
const children = [];

async function freePort() {
  const server = createServer();
  await new Promise((resolveListen, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolveListen);
  });
  const { port } = server.address();
  await new Promise(resolveClose => server.close(resolveClose));
  return port;
}

function start(command, args, env) {
  // Keep the child's output. A lane that only says "exited before becoming
  // ready" hides the one line that explains why (a missing shared library, a
  // lost port, a rejected environment), and that line is the whole diagnosis.
  const log = join(temp, `${children.length}-${command.split('/').pop()}.log`);
  const descriptor = openSync(log, 'a');
  const child = spawn(command, args, { cwd: root, env, stdio: ['ignore', descriptor, descriptor] });
  child.outputLog = log;
  children.push(child);
  return child;
}

function tail(path) {
  try {
    return readFileSync(path, 'utf8').trim().split('\n').slice(-20).join('\n');
  } catch {
    return '';
  }
}

async function waitFor(url, child, name) {
  const deadline = Date.now() + 20000;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) {
      const output = tail(child.outputLog);
      throw new Error(`${name} exited before becoming ready (code ${child.exitCode}).${output ? `\n${output}` : ''}`);
    }
    try {
      const response = await fetch(url);
      if (response.ok) return;
    } catch {}
    await new Promise(resolveDelay => setTimeout(resolveDelay, 100));
  }
  const output = tail(child.outputLog);
  throw new Error(`${name} did not become ready at ${url}.${output ? `\n${output}` : ''}`);
}

async function stopChildren() {
  for (const child of children) if (child.exitCode === null) child.kill('SIGTERM');
  await Promise.all(children.map(child => new Promise(resolveExit => {
    if (child.exitCode !== null) return resolveExit();
    const timeout = setTimeout(() => {
      if (child.exitCode === null) child.kill('SIGKILL');
      resolveExit();
    }, 3000);
    child.once('exit', () => { clearTimeout(timeout); resolveExit(); });
  })));
}

try {
  const dashboardPort = await freePort();
  const appPort = await freePort();
  const registry = join(temp, 'apps.json');
  writeFileSync(registry, '{"apps":[]}\n', { mode: 0o600 });
  const baseUrl = `http://127.0.0.1:${dashboardPort}`;
  const appUrl = `http://127.0.0.1:${appPort}/`;
  const appServer = start(process.execPath, [join(root, 'tests/e2e/test-app-server.mjs')], {
    ...process.env,
    TS_E2E_APP_PORT: String(appPort),
  });
  const rust = process.env.TS_E2E_BACKEND === 'rust';
  // TS_E2E_BINARY lets the caller point the Rust lane at an already-built
  // server -- a release binary on the owner's machine, or the artifact CI
  // built in one job and handed to another. The default keeps the historical
  // `cargo build` layout so a plain checkout needs no extra variable.
  const binary = process.env.TS_E2E_BINARY || join(root, 'target/debug/ts-server');
  const command = rust ? binary : (process.env.PYTHON || 'python3');
  const args = rust ? [] : [join(root, 'web/app.py')];
  const dashboard = start(command, args, {
    ...process.env,
    HOST: '127.0.0.1',
    PORT: String(dashboardPort),
    APPS_FILE: registry,
    TS_STATE_DIR: join(temp, 'owner-state'),
    TS_HELPER_SOCKET: join(temp, 'fixture-no-helper.sock'),
    // A server binary compiled elsewhere falls back to the STATIC_DIR baked in
    // at build time, which is the build machine's checkout and does not exist
    // on a clean runner: the process then exits with "Static files unavailable".
    // Pin it to this checkout so the lane works with any binary.
    STATIC_DIR: join(root, 'web/static'),
  });
  await Promise.all([
    waitFor(appUrl, appServer, 'Acceptance application'),
    waitFor(`${baseUrl}/api/health`, dashboard, 'Dashboard'),
  ]);

  const result = spawnSync(process.execPath, [
    join(root, 'node_modules/@playwright/test/cli.js'), 'test', '--config=playwright.config.mjs',
  ], {
    cwd: root,
    stdio: 'inherit',
    env: {
      ...process.env,
      TS_E2E_BASE_URL: baseUrl,
      TS_E2E_APP_URL: appUrl,
      TS_E2E_APP_HEALTH_URL: `${appUrl}health`,
    },
  });
  if (result.error) throw result.error;
  process.exitCode = result.status ?? 1;
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
} finally {
  await stopChildren();
  rmSync(temp, { recursive: true, force: true });
}
