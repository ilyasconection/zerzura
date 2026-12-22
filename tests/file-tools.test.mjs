import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, symlinkSync, utimesSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { setup, waitFor } from './helpers.mjs';

const prepare = async (t) => {
  const context = await setup(t);
  const session = await context.open();
  const source = join(context.dir, 'project');
  mkdirSync(join(source, 'media'), { recursive: true });
  writeFileSync(join(source, 'report.txt'), 'first');
  writeFileSync(join(source, 'media', 'clip.mp4'), Buffer.alloc(300_000, 7));
  utimesSync(join(source, 'report.txt'), 1_000_000, 1_000_000);
  const use = async (name, args) => {
    const result = await context.call(session, name, args);
    assert.ok(!result.isError, `${name}: ${result.text}`);
    return result.data;
  };
  const refused = async (name, args) => {
    const result = await context.call(session, name, args);
    assert.ok(result.isError, `${name} was not refused`);
    return result.text;
  };
  return { ...context, session, source, use, refused, desktop: join(context.dir, 'OneDrive', 'Desktop') };
};

test('files and folders are copied to where Windows keeps the user folders', async (t) => {
  const { source, desktop, use, read } = await prepare(t);
  symlinkSync(source, join(source, 'loop'));
  const copy = await use('files_copy', { from: [source], to: 'Desktop\\From assistant' });
  const target = join(desktop, 'From assistant', 'project');
  assert.equal(copy.copied, 2);
  assert.deepEqual(copy.results, [target]);
  assert.deepEqual(copy.skipped_links, [join(source, 'loop')]);
  assert.deepEqual(readFileSync(join(target, 'media', 'clip.mp4')), Buffer.alloc(300_000, 7));
  assert.equal(statSync(join(target, 'report.txt')).mtimeMs, 1_000_000_000);
  assert.deepEqual(readdirSync(target).sort(), ['media', 'report.txt']);

  const { items } = await use('files_list', { path: 'desktop/From assistant/project' });
  assert.deepEqual(items.map(({ name, type, size }) => ({ name, type, size })), [
    { name: 'media', type: 'folder', size: undefined }, { name: 'report.txt', type: 'file', size: 5 },
  ]);
  assert.doesNotMatch(read('actions.jsonl'), /report|project/);
});

test('an existing file is only replaced on request', async (t) => {
  const { source, dir, use, refused } = await prepare(t);
  const report = join(source, 'report.txt');
  const target = join(dir, 'out', 'report.txt');
  await use('files_copy', { from: [report], to: join(dir, 'out') });
  writeFileSync(report, 'second');
  assert.match(await refused('files_copy', { from: [report, join(source, 'media')], to: join(dir, 'out') }), /Nothing was copied.*already exist/);
  assert.equal(readFileSync(target, 'utf8'), 'first');
  assert.ok(!existsSync(join(dir, 'out', 'media')));
  assert.equal((await use('files_copy', { from: [report], to: join(dir, 'out'), overwrite: true })).replaced, 1);
  assert.equal(readFileSync(target, 'utf8'), 'second');
  await use('files_copy', { from: [report], to: join(dir, 'out'), rename: 'report 2.txt' });
  assert.deepEqual(readdirSync(join(dir, 'out')).sort(), ['report 2.txt', 'report.txt']);
});

test('unclear or harmful copies are refused', async (t) => {
  const { source, dir, refused } = await prepare(t);
  const report = join(source, 'report.txt');
  assert.match(await refused('files_copy', { from: [source], to: join(source, 'media') }), /into itself/);
  assert.match(await refused('files_copy', { from: [report], to: source, overwrite: true }), /into itself/);
  assert.match(await refused('files_copy', { from: [report], to: dir, rename: '../escape.txt' }), /plain name/);
  assert.match(await refused('files_copy', { from: [join(dir, 'missing')], to: dir }), /does not exist/);
  assert.match(await refused('files_copy', { from: ['report.txt'], to: dir }), /not a full path/);
  assert.match(await refused('files_list', { path: 'Music' }), /does not know a folder/);
  assert.equal(readFileSync(report, 'utf8'), 'first');
});

test('files are put on the clipboard', async (t) => {
  const { source, use, refused, read } = await prepare(t);
  await use('files_to_clipboard', { paths: [join(source, 'report.txt'), join(source, 'media')] });
  assert.deepEqual(JSON.parse(read('clipboard.json')), [join(source, 'report.txt'), join(source, 'media')]);
  assert.match(await refused('files_to_clipboard', { paths: [join(source, 'missing')] }), /does not exist/);
});

test('the stop button ends a copy and leaves no half files', async (t) => {
  const { dir, session, call, write } = await prepare(t);
  const many = join(dir, 'many');
  const target = join(dir, 'out', 'many');
  mkdirSync(many);
  for (let i = 0; i < 4_000; i++) writeFileSync(join(many, `${i}.txt`), 'x');
  const copy = call(session, 'files_copy', { from: [many], to: join(dir, 'out') });
  await waitFor(() => existsSync(target) && readdirSync(target).length > 5, 'the copy to start');
  write('click', '');
  assert.match((await copy).text, /pressed Stop/);
  await waitFor(() => !readdirSync(target).some((name) => name.endsWith('.part')), 'the last half file to go');
  const count = readdirSync(target).length;
  assert.ok(count < 4_000, `${count} files`);
  await new Promise((resolve) => setTimeout(resolve, 200));
  assert.equal(readdirSync(target).length, count);
});
