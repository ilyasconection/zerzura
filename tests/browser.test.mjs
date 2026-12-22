import assert from 'node:assert/strict';
import { existsSync, readdirSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { setup, waitFor } from './helpers.mjs';

// Set CHROME_PATH, or have a Chromium from Playwright installed.
const findChrome = () => {
  if (process.env.CHROME_PATH) return process.env.CHROME_PATH;
  const cache = join(homedir(), '.cache', 'ms-playwright');
  if (!existsSync(cache)) return '';
  return readdirSync(cache).filter((d) => /^chromium-\d+$/.test(d))
    .map((d) => join(cache, d, 'chrome-linux64', 'chrome')).find(existsSync) || '';
};
const chrome = findChrome();
// Without a UTF-8 locale, Chrome on Linux cannot open file names with accents.
process.env.LC_ALL ||= 'C.UTF-8';

const PAGE = `<title>Orders</title><h1>Orders</h1>
<form action="/saved"><input name="q" aria-label="Search"><input type="password" name="p" aria-label="Password"><button>Delete all</button></form>
<button id="icon" style="width:20px;height:20px" onclick="document.title='icon clicked'"></button>
<a href="/file.csv">Download report</a>
<table><tr onclick="document.title='row clicked'"><td>Row 7</td></tr></table>
<input type="file" id="picker" multiple style="display:none" onchange="document.title='uploaded ' + [...this.files].map((f) => f.name + ':' + f.size)">
<button onclick="picker.click()">Attach files</button>
<div id="late"></div><script>setTimeout(() => { late.textContent = 'Finished loading'; }, 700)</script>`;

test('the browser tools work on a real page', { skip: !chrome && 'no Chrome found', timeout: 60_000 }, async (t) => {
  const site = http.createServer((req, res) => {
    if (req.url === '/file.csv') {
      res.writeHead(200, { 'content-type': 'text/csv', 'content-disposition': 'attachment; filename="report.csv"' });
      return res.end('a,b\n1,2\n');
    }
    res.writeHead(200, { 'content-type': 'text/html' });
    res.end(req.url.startsWith('/saved') ? `<title>Saved</title>${req.url}` : PAGE);
  });
  await new Promise((resolve) => site.listen(0, '127.0.0.1', resolve));
  t.after(() => { site.closeAllConnections(); site.close(); });
  const address = `http://127.0.0.1:${site.address().port}/`;

  const { open, call, read, dir } = await setup(t, { chrome, chromeArgs: ['--headless=new', '--no-sandbox'] });
  const session = await open();
  const use = async (name, args) => {
    const result = await call(session, name, args);
    assert.ok(!result.isError, `${name}: ${result.text}`);
    return result.data;
  };

  assert.ok((await call(session, 'browser_open', { url: 'file:///etc/passwd' })).isError);
  const { tab, title } = await use('browser_open', { url: address });
  assert.equal(title, 'Orders');
  assert.equal((await use('browser_read', { tab, wait_for: 'Finished loading' })).found, true);

  const { elements } = await use('browser_elements', { tab });
  const ref = (name) => elements.find((e) => e.name === name).ref;
  assert.equal((await use('browser_click', { tab, ref: ref('') })).title, 'icon clicked');
  assert.equal((await use('browser_click', { tab, text: 'Row 7' })).title, 'row clicked');

  await use('browser_click', { tab, text: 'Download report' });
  await waitFor(() => read(join('downloads', 'report.csv')) === 'a,b\n1,2\n', 'the download');

  const one = join(dir, 'one.txt');
  const two = join(dir, 'two \u00e9.txt');
  writeFileSync(one, '1');
  writeFileSync(two, '22');
  assert.equal((await use('browser_upload', { tab, paths: [one] })).title, 'uploaded one.txt:1');
  assert.equal((await use('browser_upload', { tab, paths: [one, two], text: 'Attach files' })).title, 'uploaded one.txt:1,two \u00e9.txt:2');
  assert.match((await call(session, 'browser_upload', { tab, paths: [one], ref: ref('Search') })).text, /did not open a file window/);
  assert.match((await call(session, 'browser_upload', { tab, paths: [join(dir, 'missing')] })).text, /does not exist/);
  assert.match((await call(session, 'browser_upload', { tab, paths: [dir] })).text, /is a folder/);

  await use('browser_type', { tab, ref: ref('Password'), text: 'pw' });
  const saved = await use('browser_type', { tab, ref: ref('Search'), text: 'hello', enter: true });
  assert.equal(saved.title, 'Saved');
  assert.match(saved.url, /q=hello&p=pw/);

  assert.ok((await use('browser_tabs')).tabs.some((x) => x.tab === tab));
  await use('browser_close_tab', { tab });
  assert.ok((await call(session, 'browser_read', { tab })).isError);
  assert.doesNotMatch(read('actions.jsonl'), /hello|127\.0\.0\.1:/);

  await use('browser_sign_in', { url: address });
  assert.match((await call(session, 'browser_tabs')).text, /sign-in window is still open/);
});
