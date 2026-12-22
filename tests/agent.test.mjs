import assert from 'node:assert/strict';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { createAgent } from '../src/agent.mjs';
import { waitFor } from './helpers.mjs';

const fake = join(dirname(fileURLToPath(import.meta.url)), 'fake-agent.mjs');
const isRunning = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };

test('a call that takes too long ends the agent, so no input outlives the stop button', async (t) => {
  const agent = createAgent({ command: [process.execPath, fake], log: () => {}, callTimeoutMs: 300 });
  t.after(() => agent.close());
  const { pid } = JSON.parse((await agent.call('desktop_find')).content[0].text).data;
  await assert.rejects(agent.call('desktop_type', { hang: true }), /did not answer in time/);
  await waitFor(() => !isRunning(pid), 'the agent to end');
  assert.ok((await agent.call('desktop_find')).content);
});
