import { randomBytes } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadConfig } from '../src/config.mjs';
import { createServer } from '../src/server.mjs';

const here = dirname(fileURLToPath(import.meta.url));

export const waitFor = async (check, what = 'condition') => {
  const end = Date.now() + 10_000;
  while (Date.now() < end) {
    const value = await check();
    if (value) return value;
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  throw new Error(`Timed out waiting for ${what}`);
};

export const setup = async (t, overrides = {}) => {
  const dir = mkdtempSync(join(tmpdir(), 'zerzura-test-'));
  const token = randomBytes(24).toString('hex');
  writeFileSync(join(dir, 'token'), token);
  process.env.TEST_DIR = dir;
  const configFile = join(dir, 'config.json');
  writeFileSync(configFile, JSON.stringify({
    tokenFile: join(dir, 'token'),
    logFile: join(dir, 'actions.jsonl'),
    powershell: join(here, 'fake-powershell.mjs'),
    agentCommand: [process.execPath, join(here, 'fake-agent.mjs')],
    ...overrides,
  }));
  let server;
  let url;
  const start = async () => {
    ({ server } = createServer(loadConfig(configFile)));
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    url = `http://127.0.0.1:${server.address().port}/mcp`;
  };
  const stop = async () => {
    server.closeAllConnections();
    await new Promise((resolve) => server.close(resolve));
  };
  await start();
  t.after(async () => {
    await stop();
    rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  });

  let nextId = 0;
  const post = async (message, { session, bearer = token, signal } = {}) => {
    const res = await fetch(url, {
      method: 'POST',
      signal,
      headers: { authorization: `Bearer ${bearer}`, ...(session ? { 'mcp-session-id': session } : {}) },
      body: typeof message === 'string' ? message : JSON.stringify({ jsonrpc: '2.0', ...message }),
    });
    const body = await res.text();
    return { status: res.status, session: res.headers.get('mcp-session-id'), body: body ? JSON.parse(body) : null };
  };
  const open = async () => (await post({ id: ++nextId, method: 'initialize', params: {} })).session;
  const call = async (session, name, args = {}, options = {}) => {
    const { body } = await post({ id: options.id ?? ++nextId, method: 'tools/call', params: { name, arguments: args } }, { session, ...options });
    const result = body.result;
    const text = result?.content?.[0]?.text;
    let data = null;
    try { data = JSON.parse(text); } catch {}
    return { isError: Boolean(result?.isError), text, data, raw: body };
  };
  const read = (name) => (existsSync(join(dir, name)) ? readFileSync(join(dir, name), 'utf8') : '');
  const write = (name, content) => writeFileSync(join(dir, name), typeof content === 'string' ? content : JSON.stringify(content));
  const restart = async () => { await stop(); await start(); };
  return { dir, url, restart, token, post, open, call, read, write };
};
