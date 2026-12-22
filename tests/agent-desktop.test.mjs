import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { APP_DIR } from '../src/config.mjs';
import { setup } from './helpers.mjs';

const binary = join(APP_DIR, 'node_modules', 'agent-desktop', 'bin', `agent-desktop-${process.platform}-${process.arch}${process.platform === 'win32' ? '.exe' : ''}`);

test('the real agent-desktop answers through the server', { skip: !existsSync(binary) && 'run npm ci first' }, async (t) => {
  const { post, open, call, read } = await setup(t, { agentCommand: undefined });
  const session = await open();
  const tools = (await post({ id: 1, method: 'tools/list' }, { session })).body.result.tools;
  assert.ok(tools.some((tool) => tool.name === 'desktop_find'));
  assert.ok(tools.some((tool) => tool.name === 'desktop_batch'));
  assert.equal((await call(session, 'desktop_version')).data.ok, true);
  const batch = await call(session, 'desktop_batch', { commands_json: JSON.stringify([{ command: 'version', args: {} }, { command: 'wait', args: { ms: 10 } }]), stop_on_error: true });
  assert.equal(batch.data.ok, true, batch.text);
  assert.doesNotMatch(read('actions.jsonl'), /cursor-overlay-failed/);
});
