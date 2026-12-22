import { spawn } from 'node:child_process';
import { mkdirSync } from 'node:fs';
import { killTree } from './process.mjs';

const COMMAND_TIMEOUT_MS = 30_000;

const KEYS = {
  enter: { key: 'Enter', code: 'Enter', vk: 13, text: '\r' },
  escape: { key: 'Escape', code: 'Escape', vk: 27 },
  tab: { key: 'Tab', code: 'Tab', vk: 9 },
  arrowdown: { key: 'ArrowDown', code: 'ArrowDown', vk: 40 },
  arrowup: { key: 'ArrowUp', code: 'ArrowUp', vk: 38 },
  pagedown: { key: 'PageDown', code: 'PageDown', vk: 34 },
  pageup: { key: 'PageUp', code: 'PageUp', vk: 33 },
  end: { key: 'End', code: 'End', vk: 35 },
  home: { key: 'Home', code: 'Home', vk: 36 },
};

const string = { type: 'string' };
const integer = { type: 'integer' };
const tool = (name, description, properties = {}, required = []) => ({
  name, description, inputSchema: { type: 'object', properties, required, additionalProperties: false },
});

export const BROWSER_TOOLS = [
  tool('browser_open', 'Open an http(s) address in the assistant\'s own Chrome window. Without tab, a new tab is used.', { url: string, tab: string }, ['url']),
  tool('browser_tabs', 'List the open tabs in the assistant\'s own Chrome window.'),
  tool('browser_close_tab', 'Close one tab.', { tab: string }, ['tab']),
  tool('browser_read', 'Read the text of a page. Use start and max for long pages, selector for one part of it, and wait_for to wait until a text appears.', { tab: string, start: integer, max: integer, selector: string, wait_for: string }, ['tab']),
  tool('browser_elements', 'List the elements that can be clicked or filled in, each with a ref. search filters by name.', { tab: string, search: string, max: integer }, ['tab']),
  tool('browser_click', 'Click an element by ref (from browser_elements) or by its visible text. nth picks one when the text appears more than once, starting at 0.', { tab: string, ref: string, text: string, nth: integer }, ['tab']),
  tool('browser_type', 'Replace the content of a field, by ref. enter presses Enter afterwards.', { tab: string, ref: string, text: string, enter: { type: 'boolean' } }, ['tab', 'ref', 'text']),
  tool('browser_press', `Press one key: ${Object.keys(KEYS).join(', ')}.`, { tab: string, key: { type: 'string', enum: Object.keys(KEYS) } }, ['tab', 'key']),
  tool('browser_upload', 'Give files to a web page. Without ref or text, the page must have exactly one file field. Otherwise name the button that opens the file window, by ref or by its visible text. Paths work as in files_copy. Check on the page that the files arrived.', { tab: string, paths: { type: 'array', items: string, minItems: 1, maxItems: 50 }, ref: string, text: string, nth: integer }, ['tab', 'paths']),
  tool('browser_sign_in', 'Open the assistant\'s Chrome as a normal window so the user can sign in to a site. The user closes that window when done; the sign-in is then kept for the other browser tools.', { url: string }, ['url']),
];

// The functions below are sent to the page as source text, so they must be self-contained.

const pageElements = ({ search, max }) => {
  const selector = 'a[href],button,input,select,textarea,summary,[role=button],[role=link],[role=tab],[role=menuitem],[role=option],[role=checkbox],[role=radio],[role=switch],[role=combobox],[role=row],[contenteditable=true]';
  const nameOf = (e) => (e.getAttribute('aria-label') || (e.innerText || '').trim() || e.getAttribute('title') || e.getAttribute('placeholder')
    || e.querySelector('img[alt]')?.getAttribute('alt') || (/^(button|submit|reset)$/i.test(e.type || '') ? e.value : '') || '').replace(/\s+/g, ' ').slice(0, 140);
  document.querySelectorAll('[data-assistant-ref]').forEach((e) => e.removeAttribute('data-assistant-ref'));
  const elements = [];
  for (const e of document.querySelectorAll(selector)) {
    const box = e.getBoundingClientRect();
    const style = getComputedStyle(e);
    if (box.width < 2 || box.height < 2 || style.visibility === 'hidden' || style.display === 'none') continue;
    const name = nameOf(e);
    if (search && !name.toLowerCase().includes(search.toLowerCase())) continue;
    const ref = String(elements.length + 1);
    e.setAttribute('data-assistant-ref', ref);
    const item = { ref, role: e.getAttribute('role') || e.tagName.toLowerCase(), name };
    if (e.tagName === 'INPUT') item.type = e.type;
    if (e.tagName === 'A') item.href = e.href.slice(0, 200);
    if (e.disabled || e.getAttribute('aria-disabled') === 'true') item.disabled = true;
    elements.push(item);
    if (elements.length >= max) break;
  }
  return { count: elements.length, elements };
};

const pageLocate = ({ ref, text, nth }) => {
  let e = null;
  if (ref) e = document.querySelector(`[data-assistant-ref="${CSS.escape(ref)}"]`);
  else {
    const wanted = text.trim().toLowerCase();
    const textOf = (x) => (x.innerText || '').trim().toLowerCase();
    const matches = [...document.body.querySelectorAll('*')].filter((x) => {
      if (!textOf(x).includes(wanted) || [...x.children].some((c) => textOf(c).includes(wanted))) return false;
      const box = x.getBoundingClientRect();
      return box.width >= 2 && box.height >= 2;
    });
    const exact = matches.filter((x) => textOf(x) === wanted);
    e = (exact.length ? exact : matches)[nth] || null;
    e = e?.closest('a[href],button,[role=button],[role=link],[role=tab],[role=menuitem],[role=option],[role=row],tr,summary,label') || e;
  }
  if (!e) return { error: 'Element not found. List the elements again.' };
  e.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  const box = e.getBoundingClientRect();
  const x = box.left + box.width / 2;
  const y = box.top + box.height / 2;
  const top = document.elementFromPoint(x, y);
  return {
    x, y,
    name: (e.getAttribute('aria-label') || e.innerText || e.getAttribute('title') || e.value || '').trim().replace(/\s+/g, ' ').slice(0, 100),
    covered: !(top && (top === e || e.contains(top) || top.contains(e))),
    editable: /^(input|textarea|select)$/i.test(e.tagName) || e.isContentEditable,
  };
};

const pageFocus = ({ ref }) => {
  const e = document.querySelector(`[data-assistant-ref="${CSS.escape(ref)}"]`);
  e.focus();
  if (typeof e.select === 'function') e.select();
  else if (e.isContentEditable) document.getSelection().selectAllChildren(e);
};

const pageFileField = () => {
  const fields = [...document.querySelectorAll('input[type=file]')].filter((e) => !e.disabled);
  return fields.length === 1 ? fields[0] : null;
};

const pageText = ({ selector }) => {
  const root = selector ? document.querySelector(selector) : document.body;
  return { title: document.title, url: location.href, text: root ? root.innerText : null };
};

const pageState = () => ({ title: document.title, url: location.href, loaded: document.readyState === 'complete' });

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const clamp = (value, fallback, max) => Math.min(Math.max(Number(value) || fallback, 1), max);

const webAddress = (value) => {
  let url;
  try { url = new URL(String(value)); } catch { throw new Error('That is not a valid address.'); }
  if (!/^https?:$/.test(url.protocol)) throw new Error('Only http and https addresses can be opened.');
  return url.href;
};

// Drives a separate Chrome profile through a private pipe, so no debugging port is opened.
export const createBrowser = ({ config, log }) => {
  let chrome = null;
  let ready = null;
  let signIn = null;
  let stops = 0;
  let nextId = 0;
  const pending = new Map();
  const attached = new Map();
  const choosers = new Map();

  const ended = (reason) => {
    for (const { reject, timer } of pending.values()) { clearTimeout(timer); reject(new Error(reason)); }
    pending.clear();
    attached.clear();
    chrome = null;
    ready = null;
  };

  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    if (!chrome) return reject(new Error('Chrome is not running.'));
    const id = ++nextId;
    const timer = setTimeout(() => { pending.delete(id); reject(new Error(`Chrome did not answer ${method}.`)); }, COMMAND_TIMEOUT_MS);
    pending.set(id, { resolve, reject, timer });
    chrome.stdio[3].write(`${JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) })}\0`);
  });

  const receive = (raw) => {
    let message;
    try { message = JSON.parse(raw); } catch { return; }
    if (message.method === 'Target.detachedFromTarget') {
      for (const [target, session] of attached) if (session === message.params.sessionId) attached.delete(target);
    }
    if (message.method === 'Page.fileChooserOpened') choosers.get(message.sessionId)?.(message.params);
    const waiting = pending.get(message.id);
    if (!waiting) return;
    pending.delete(message.id);
    clearTimeout(waiting.timer);
    if (message.error) waiting.reject(new Error(message.error.message));
    else waiting.resolve(message.result || {});
  };

  const launch = (args, stdio) => {
    if (!config.chrome) throw new Error('Google Chrome was not found on this computer.');
    mkdirSync(config.chromeProfile, { recursive: true });
    return spawn(config.chrome, [`--user-data-dir=${config.chromeProfile}`, '--no-first-run', '--no-default-browser-check', ...config.chromeArgs, ...args], { stdio });
  };

  const start = () => {
    if (signIn) throw new Error('The sign-in window is still open. Ask the user to close it first.');
    if (ready) return ready;
    mkdirSync(config.downloadDir, { recursive: true });
    const started = launch([
      '--remote-debugging-pipe', '--disable-backgrounding-occluded-windows',
      '--disable-renderer-backgrounding', '--disable-background-timer-throttling', 'about:blank',
    ], ['ignore', 'ignore', 'ignore', 'pipe', 'pipe']);
    chrome = started;
    let rest = '';
    started.stdio[4].setEncoding('utf8');
    started.stdio[4].on('data', (chunk) => {
      const messages = (rest + chunk).split('\0');
      rest = messages.pop();
      messages.forEach(receive);
    });
    started.stdio[3].on('error', () => {});
    started.on('error', (error) => { if (chrome === started) ended(`Chrome could not start: ${error.message}`); });
    started.on('exit', () => { if (chrome === started) ended('Chrome was closed.'); });
    ready = send('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath: config.downloadDir });
    ready.catch(() => { if (chrome === started) stop(); });
    return ready;
  };

  const stop = () => {
    stops += 1;
    const old = chrome;
    ended('Chrome was stopped.');
    if (old) killTree(old);
  };

  // Lets Chrome save cookies and exit by itself, and ends it if it does not.
  const quit = async () => {
    const old = chrome;
    if (!old) return;
    const exited = new Promise((resolve) => old.once('exit', resolve));
    send('Browser.close').catch(() => {});
    await Promise.race([exited, sleep(5_000)]);
    if (chrome === old) { ended('Chrome was closed.'); killTree(old); }
  };

  const listTabs = async () => (await send('Target.getTargets')).targetInfos
    .filter((target) => target.type === 'page')
    .map(({ targetId, title, url }) => ({ id: targetId, tab: targetId.slice(0, 8), title, url }));

  const attach = async (tab) => {
    const matches = tab ? (await listTabs()).filter((t) => t.id.startsWith(tab)) : [];
    if (matches.length !== 1) throw new Error('Unknown tab. See browser_tabs.');
    const { id } = matches[0];
    if (!attached.has(id)) {
      const { sessionId } = await send('Target.attachToTarget', { targetId: id, flatten: true });
      attached.set(id, sessionId);
      await send('Page.enable', {}, sessionId);
    }
    return { id, session: attached.get(id) };
  };

  const evaluate = async (session, fn, args = {}) => {
    const { result, exceptionDetails: failure } = await send('Runtime.evaluate', {
      expression: `(${fn})(${JSON.stringify(args)})`, returnByValue: true,
    }, session);
    if (failure) throw new Error(String(failure.exception?.description || failure.text).slice(0, 300));
    return result.value;
  };

  const settle = async (session, limitMs) => {
    const end = Date.now() + limitMs;
    let state = { title: '', url: '', loaded: false };
    do {
      await sleep(300);
      try { state = await evaluate(session, pageState); } catch (error) { if (!chrome) throw error; }
    } while (!state.loaded && Date.now() < end);
    return state;
  };

  const press = async (session, key) => {
    const base = { key: key.key, code: key.code, windowsVirtualKeyCode: key.vk, nativeVirtualKeyCode: key.vk };
    await send('Input.dispatchKeyEvent', { type: key.text ? 'keyDown' : 'rawKeyDown', ...base, ...(key.text ? { text: key.text } : {}) }, session);
    await send('Input.dispatchKeyEvent', { type: 'keyUp', ...base }, session);
  };

  const locate = async (session, target) => {
    const element = await evaluate(session, pageLocate, target);
    if (element.error) throw new Error(element.error);
    return element;
  };

  const click = async (session, { ref, text, nth }) => {
    if (!ref && !text) throw new Error('Give a ref or a text.');
    const element = await locate(session, { ref, text, nth: Number(nth) || 0 });
    if (element.covered) throw new Error('Another element covers it. Close that first.');
    const point = { x: element.x, y: element.y };
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point }, session);
    await send('Input.dispatchMouseEvent', { type: 'mousePressed', ...point, button: 'left', clickCount: 1 }, session);
    await send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...point, button: 'left', clickCount: 1 }, session);
    return element;
  };

  // Clicks the page's own upload button and answers its file window before Windows shows one.
  const chooseFiles = async (session, target, paths) => {
    let timer;
    const opened = new Promise((resolve, reject) => {
      choosers.set(session, resolve);
      timer = setTimeout(() => reject(new Error('That element did not open a file window.')), 8_000);
    });
    opened.catch(() => {});
    try {
      await send('Page.setInterceptFileChooserDialog', { enabled: true }, session);
      await click(session, target);
      const { mode, backendNodeId } = await opened;
      if (mode === 'selectSingle' && paths.length > 1) throw new Error('This page takes one file at a time.');
      await send('DOM.setFileInputFiles', { files: paths, backendNodeId }, session);
    } finally {
      clearTimeout(timer);
      choosers.delete(session);
      await send('Page.setInterceptFileChooserDialog', { enabled: false }, session).catch(() => {});
    }
  };

  const actions = {
    browser_tabs: async () => ({ tabs: (await listTabs()).map(({ id, ...tab }) => tab) }),

    browser_open: async ({ url, tab }) => {
      const address = webAddress(url);
      const { id, session } = await attach(tab || (await send('Target.createTarget', { url: 'about:blank' })).targetId);
      const { errorText } = await send('Page.navigate', { url: address }, session);
      // Chrome reports ERR_ABORTED when the address turns out to be a download.
      if (errorText && errorText !== 'net::ERR_ABORTED') throw new Error(errorText);
      return { tab: id.slice(0, 8), ...await settle(session, 15_000) };
    },

    browser_close_tab: async ({ tab }) => {
      await send('Target.closeTarget', { targetId: (await attach(tab)).id });
      return { closed: true };
    },

    browser_read: async ({ tab, start: from, max, selector, wait_for: waitFor }) => {
      const { session } = await attach(tab);
      const end = Date.now() + 20_000;
      let page = await evaluate(session, pageText, { selector });
      while (waitFor && !page.text?.includes(waitFor) && Date.now() < end) {
        await sleep(500);
        page = await evaluate(session, pageText, { selector });
      }
      if (page.text === null) throw new Error('The selector matches nothing on this page.');
      const first = Math.max(Number(from) || 0, 0);
      return {
        title: page.title, url: page.url, length: page.text.length, start: first,
        text: page.text.slice(first, first + clamp(max, 20_000, 60_000)),
        ...(waitFor ? { found: page.text.includes(waitFor) } : {}),
      };
    },

    browser_elements: async ({ tab, search, max }) => {
      const { session } = await attach(tab);
      return evaluate(session, pageElements, { search: search || '', max: clamp(max, 150, 500) });
    },

    browser_click: async ({ tab, ref, text, nth }) => {
      const { session } = await attach(tab);
      const element = await click(session, { ref, text, nth });
      await sleep(500);
      const state = await settle(session, 8_000);
      return { clicked: element.name, ...state, tab_count: (await listTabs()).length };
    },

    browser_type: async ({ tab, ref, text, enter }) => {
      const { session } = await attach(tab);
      if (!(await locate(session, { ref })).editable) throw new Error('That element is not a field.');
      await evaluate(session, pageFocus, { ref });
      await send('Input.insertText', { text: String(text) }, session);
      if (enter) { await press(session, KEYS.enter); await sleep(500); }
      return { typed: true, ...await settle(session, enter ? 8_000 : 1_000) };
    },

    browser_upload: async ({ tab, paths, ref, text, nth }) => {
      const { session } = await attach(tab);
      if (ref || text) await chooseFiles(session, { ref, text, nth }, paths);
      else {
        const { result } = await send('Runtime.evaluate', { expression: `(${pageFileField})()` }, session);
        if (!result.objectId) throw new Error('This page does not have exactly one file field. Name the upload button by ref or text.');
        await send('DOM.setFileInputFiles', { files: paths, objectId: result.objectId }, session);
      }
      await sleep(500);
      return { given: paths.length, ...await settle(session, 8_000) };
    },

    browser_press: async ({ tab, key }) => {
      if (!Object.hasOwn(KEYS, key)) throw new Error(`Unknown key. Use one of: ${Object.keys(KEYS).join(', ')}.`);
      const { session } = await attach(tab);
      await press(session, KEYS[key]);
      return { pressed: key, ...await settle(session, 2_000) };
    },
  };

  const openSignIn = async ({ url }) => {
    const address = webAddress(url);
    if (signIn) throw new Error('The sign-in window is already open.');
    const before = stops;
    if (chrome) await quit();
    if (stops !== before) throw new Error('Chrome was stopped.');
    const started = launch([address], 'ignore');
    signIn = started;
    const done = () => { if (signIn === started) signIn = null; };
    started.on('error', done);
    started.on('exit', done);
    return { opened: true, next: 'Ask the user to sign in and then close that Chrome window.' };
  };

  return {
    call: async (name, args) => {
      try {
        let value;
        if (name === 'browser_sign_in') value = await openSignIn(args);
        else {
          if (!Object.hasOwn(actions, name)) throw new Error(`Unknown tool ${name}.`);
          await start();
          value = await actions[name](args);
        }
        return { isError: false, text: JSON.stringify(value) };
      } catch (error) {
        log({ event: 'browser-error', tool: name });
        return { isError: true, text: error.message };
      }
    },
    stop,
    quit,
    dispose: () => { stop(); if (signIn) killTree(signIn); },
  };
};
