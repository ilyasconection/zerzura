import assert from 'node:assert/strict';
import { mkdirSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { setup, waitFor } from './helpers.mjs';

const isAlive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };

test('requests without the right token are refused', async (t) => {
  const { post, url } = await setup(t);
  assert.equal((await post({ id: 1, method: 'initialize' }, { bearer: 'wrong' })).status, 401);
  assert.equal((await fetch(url, { method: 'POST', body: '{}' })).status, 401);
});

test('the server introduces itself with its logo as PNG', async (t) => {
  const { post } = await setup(t);
  const { icons } = (await post({ id: 1, method: 'initialize' })).body.result.serverInfo;
  assert.deepEqual(icons.map((icon) => icon.sizes[0]), ['48x48', '256x256']);
  for (const { src, mimeType, sizes } of icons) {
    assert.equal(mimeType, 'image/png');
    const png = Buffer.from(src.replace('data:image/png;base64,', ''), 'base64');
    assert.equal(png.toString('latin1', 1, 4), 'PNG');
    assert.equal(`${png.readUInt32BE(16)}x${png.readUInt32BE(20)}`, sizes[0]);
  }
});

test('malformed requests get a clear error', async (t) => {
  const { post } = await setup(t);
  assert.equal((await post('{')).status, 400);
  assert.equal((await post('[]')).status, 400);
  assert.equal((await post({ id: 1, method: 'tools/list' }, { session: 'nope' })).status, 404);
  const session = (await post({ id: 1, method: 'initialize' })).session;
  assert.equal((await post({ id: 2, method: 'no/such' }, { session })).body.error.code, -32601);
});

test('one server lists desktop, file and question tools, without internals', async (t) => {
  const { post, open, read } = await setup(t);
  const session = await open();
  const names = (await post({ id: 9, method: 'tools/list' }, { session })).body.result.tools.map((x) => x.name);
  for (const name of ['desktop_find', 'desktop_click', 'desktop_batch', 'files_copy', 'ask_user']) assert.ok(names.includes(name), name);
  assert.ok(!names.some((name) => /session|sandbox/.test(name)));
  assert.equal(read('powershell.log'), '', 'listing tools must not show the stop button');
});

test('calls reach the agent in headed mode and labels are not filtered', async (t) => {
  const { open, call } = await setup(t);
  const session = await open();
  const { data } = await call(session, 'desktop_click', { name: 'Delete' });
  assert.deepEqual(data.data.args, { name: 'Delete' });
  assert.deepEqual(data.data.argv, ['mcp', '--headed']);
});

test('text is typed key by key unless the caller sets an interval', async (t) => {
  const { open, call } = await setup(t);
  const session = await open();
  const typed = await call(session, 'desktop_type', { ref_id: '@s1:e1', text: 'a' });
  assert.equal(typed.data.data.args.interval_ms, 15);
  const chosen = await call(session, 'desktop_type', { ref_id: '@s1:e1', text: 'a', interval_ms: 40 });
  assert.equal(chosen.data.data.args.interval_ms, 40);
  const commands = [{ command: 'type', args: { text: 'a' } }, { command: 'type', args: { text: 'b', interval_ms: 40 } }, { command: 'press', args: { combo: 'tab' } }];
  const batch = await call(session, 'desktop_batch', { commands_json: JSON.stringify(commands) });
  assert.deepEqual(JSON.parse(batch.data.data.args.commands_json).map(({ args }) => args.interval_ms), [15, 40, undefined]);
  const broken = await call(session, 'desktop_batch', { commands_json: 'not json' });
  assert.equal(broken.data.data.args.commands_json, 'not json');
});

test('typing a line break is refused, because the agent would drop it silently', async (t) => {
  const { open, call } = await setup(t);
  const session = await open();
  const single = await call(session, 'desktop_type', { ref_id: '@s1:e1', text: 'a\nb' });
  assert.ok(single.isError);
  assert.match(single.text, /desktop_set_value/);
  const batch = await call(session, 'desktop_batch', { commands_json: JSON.stringify([{ command: 'type', args: { text: 'a\r\nb' } }]) });
  assert.ok(batch.isError);
  assert.match(batch.text, /desktop_set_value/);
});

test('hidden tools cannot be called', async (t) => {
  const { open, call } = await setup(t);
  assert.ok((await call(await open(), 'desktop_session_start')).isError);
});

test('a stale ref that is safe to repeat is retried once', async (t) => {
  const { open, call } = await setup(t);
  assert.equal((await call(await open(), 'desktop_click', { stale: true })).data.ok, true);
});

test('a crashed agent is reported and starts again on the next call', async (t) => {
  const { open, call } = await setup(t);
  const session = await open();
  const crashed = await call(session, 'desktop_click', { crash: true });
  assert.ok(crashed.isError);
  assert.match(crashed.text, /exit code 3/);
  assert.equal((await call(session, 'desktop_click')).data.ok, true);
});

test('the stop button ends running work and keeps the session stopped', async (t) => {
  const { open, call, read, write } = await setup(t);
  const session = await open();
  const { pid } = (await call(session, 'desktop_find')).data.data;
  const running = call(session, 'desktop_batch', { hang: true });
  await waitFor(() => read('powershell.log').includes('stop-button.ps1'), 'the button');
  write('click', '');
  const stopped = await running;
  assert.ok(stopped.isError);
  assert.match(stopped.text, /pressed Stop/);
  await waitFor(() => !isAlive(pid), 'the agent to end');
  assert.match((await call(session, 'desktop_click')).text, /pressed Stop/);
  assert.match((await call(session, 'files_list', { path: '/' })).text, /pressed Stop/);
  assert.match((await call(session, 'ask_user', { question: 'Go on?' })).text, /pressed Stop/);
});

test('turning the server off and on allows work again after a stop', async (t) => {
  const { open, call, read, write, dir } = await setup(t);
  const session = await open();
  await call(session, 'desktop_find');
  await waitFor(() => read('powershell.log').includes('stop-button.ps1'), 'the button');
  write('click', '');
  await waitFor(async () => (await call(session, 'desktop_find')).isError, 'the stop');
  rmSync(join(dir, 'click'));
  assert.equal((await call(await open(), 'desktop_find')).data.ok, true);
});

test('the button is shown once per working period and disappears when idle', async (t) => {
  const { open, call, read } = await setup(t, { buttonSeconds: 0.5 });
  const session = await open();
  await call(session, 'desktop_find');
  await call(session, 'desktop_find');
  const lines = (await waitFor(() => read('powershell.log'), 'the button')).trim().split('\n');
  assert.equal(lines.length, 1);
  await waitFor(() => !isAlive(Number(lines[0].split(' ')[1])), 'the button to hide');
});

test('a stopped session stays stopped after the server restarts', async (t) => {
  const { open, call, write, restart, dir } = await setup(t);
  const session = await open();
  await call(session, 'desktop_find');
  write('click', '');
  await waitFor(async () => (await call(session, 'desktop_find')).isError, 'the stop');
  rmSync(join(dir, 'click'));
  await restart();
  assert.match((await call(session, 'desktop_find')).text, /pressed Stop/);
  assert.equal((await call(await open(), 'desktop_find')).data.ok, true);
});

test('nothing runs when the stop button cannot be shown', async (t) => {
  const { open, call, write, dir } = await setup(t);
  const session = await open();
  write('broken', '');
  const refused = await call(session, 'desktop_click');
  assert.ok(refused.isError);
  assert.match(refused.text, /nothing was done/);
  rmSync(join(dir, 'broken'));
  assert.equal((await call(session, 'desktop_click')).data.ok, true);
});

test('the button stays while a long call is still running', async (t) => {
  const { open, call, read, write } = await setup(t, { buttonSeconds: 0.2 });
  const session = await open();
  const running = call(session, 'desktop_batch', { hang: true });
  const pid = Number((await waitFor(() => read('powershell.log'), 'the button')).split(' ')[1]);
  await new Promise((resolve) => setTimeout(resolve, 800));
  assert.ok(isAlive(pid));
  write('click', '');
  assert.match((await running).text, /pressed Stop/);
  assert.doesNotMatch(read('actions.jsonl'), /stop-button-failed/);
});

test('a cancelled call stops the agent, and the next call works', async (t) => {
  const { open, call, post } = await setup(t);
  const session = await open();
  const { pid } = (await call(session, 'desktop_find')).data.data;
  const abort = new AbortController();
  const aborted = call(session, 'desktop_batch', { hang: true }, { signal: abort.signal });
  setTimeout(() => abort.abort(), 100);
  await assert.rejects(aborted);
  await waitFor(() => !isAlive(pid), 'the agent to end');

  const pending = call(session, 'desktop_batch', { hang: true }, { id: 'x1' });
  await new Promise((resolve) => setTimeout(resolve, 300));
  await post({ method: 'notifications/cancelled', params: { requestId: 'x1' } }, { session });
  assert.ok((await pending).isError);
  assert.equal((await call(session, 'desktop_find')).data.ok, true);
});

test('questions return the answer and are not treated as commands', async (t) => {
  const { open, call, read, write } = await setup(t, { language: 'id' });
  const session = await open();
  write('answer.json', { result: 'choice', choice: 'Ya', text: 'besok' });
  assert.equal((await call(session, 'ask_user', { question: 'Kirim "sekarang"; $x?' })).text, 'The user chose: "Ya", and wrote: "besok"');
  const shown = JSON.parse(read('question.json'));
  assert.equal(shown.question, 'Kirim "sekarang"; $x?');
  assert.deepEqual(shown.choices, ['Ya', 'Tidak']);
  write('answer.json', { result: 'closed' });
  assert.match((await call(session, 'ask_user', { question: 'Go on?' })).text, /Do not go ahead/);
  assert.ok((await call(session, 'ask_user', { question: 'x', choices: ['one'] })).isError);
});

test('an update is offered once and installed only after a click', async (t) => {
  const source = join('/tmp', `zerzura-source-${process.pid}`);
  mkdirSync(source, { recursive: true });
  t.after(() => rmSync(source, { recursive: true, force: true }));
  const { open, read, write, dir } = await setup(t, { source, updateTask: 'Test Update' });
  write(join('..', source.split('/').pop(), 'package.json'), { version: '99.0.0' });
  write('answer.json', { result: 'choice', choice: 'Later' });
  await open();
  await waitFor(() => read('actions.jsonl').includes('update-offered'), 'the offer');
  assert.match(read('actions.jsonl'), /"version":"99\.0\.0","accepted":false/);
  await open();
  assert.equal(read('powershell.log').split('ask.ps1').length - 1, 1, dir);
});

test('the log holds tool names but no arguments', async (t) => {
  const { open, call, read } = await setup(t);
  await call(await open(), 'desktop_click', { text: 'private words' });
  assert.match(read('actions.jsonl'), /desktop_click/);
  assert.doesNotMatch(read('actions.jsonl'), /private words/);
});
