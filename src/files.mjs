import { randomUUID } from 'node:crypto';
import { createReadStream, createWriteStream } from 'node:fs';
import { mkdir, readdir, rename, rm, stat, statfs, utimes, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, dirname, isAbsolute, join, normalize, relative, resolve } from 'node:path';
import { pipeline } from 'node:stream/promises';
import { APP_DIR } from './config.mjs';
import { killTree, runPowerShell } from './process.mjs';

const MAX_LISTED = 500;
const MAX_FILES = 20_000;
const POWERSHELL_TIMEOUT_MS = 30_000;
const FOLDERS = ['Desktop', 'Documents', 'Downloads', 'Pictures', 'Videos', 'Music'];
const PATH_HELP = `A path is a full Windows path, or starts with ${FOLDERS.join(', ')}.`;

const string = { type: 'string' };
const paths = { type: 'array', items: { type: 'string', minLength: 1 }, minItems: 1, maxItems: 100 };
const tool = (name, description, properties, required) => ({
  name, description: `${description} ${PATH_HELP}`, inputSchema: { type: 'object', properties, required, additionalProperties: false },
});

export const FILE_TOOLS = [
  tool('files_list', 'List a folder on the user\'s computer, or show the size and date of one file.', { path: string }, ['path']),
  tool('files_copy', 'Copy files or folders on the user\'s computer into the folder to, which is created when it does not exist. rename gives a single file or folder a new name. Existing files are only replaced with overwrite. Nothing is ever deleted.', { from: paths, to: string, rename: string, overwrite: { type: 'boolean' } }, ['from', 'to']),
  tool('files_to_clipboard', 'Put files or folders on the clipboard, as if the user had copied them in File Explorer. Pressing Ctrl+V then pastes them into a chat, an email or a folder.', { paths }, ['paths']),
];

const explain = (error) => ({
  ENOENT: 'does not exist',
  EACCES: 'cannot be opened: access denied',
  EPERM: 'cannot be changed: access denied, or it is open in another program',
  EBUSY: 'is open in another program',
  ENOSPC: 'does not fit: the disk is full',
}[error.code] || error.message);

const failure = (path, error) => (error.name === 'AbortError' ? error : new Error(`${path} ${explain(error)}.`));

const isInside = (folder, path) => {
  const way = relative(folder, path);
  return !way || !(way.startsWith('..') || isAbsolute(way));
};

export const createFiles = ({ config, log }) => {
  const running = new Map();
  let known = null;

  const powershell = (args, signal) => new Promise((done, fail) => {
    const child = runPowerShell(config, join(APP_DIR, 'windows', 'files.ps1'), args);
    let output = '';
    const end = () => killTree(child);
    const timer = setTimeout(end, POWERSHELL_TIMEOUT_MS);
    signal.addEventListener('abort', end, { once: true });
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk) => { output += chunk; });
    child.on('error', fail);
    child.on('close', (code) => {
      clearTimeout(timer);
      signal.removeEventListener('abort', end);
      if (signal.aborted) return fail(signal.reason);
      return code === 0 ? done(output) : fail(new Error('Windows did not accept the request.'));
    });
  });

  // Windows may keep Desktop or Documents somewhere else, such as in OneDrive, so it is asked where they are.
  const locate = async (path, signal) => {
    const text = String(path).trim();
    const [first, ...rest] = text.split(/[\\/]+/);
    const name = FOLDERS.find((folder) => folder.toLowerCase() === first.toLowerCase());
    if (name) {
      known ||= JSON.parse(await powershell([], signal));
      if (!known[name]) throw new Error(`Windows does not know a folder called ${name}.`);
      return join(known[name], ...rest);
    }
    if (!isAbsolute(text)) throw new Error(`${text} is not a full path. ${PATH_HELP}`);
    return normalize(text);
  };

  const existing = async (list, signal) => {
    const found = [];
    for (const item of list) {
      const path = await locate(item, signal);
      const info = await stat(path).catch((error) => { throw failure(path, error); });
      found.push({ path, info });
    }
    return found;
  };

  const plan = async (source, target, work, signal) => {
    signal.throwIfAborted();
    if (work.files.length >= MAX_FILES) throw new Error(`That is more than ${MAX_FILES} files. Copy a smaller folder.`);
    if (!source.info.isDirectory()) {
      work.files.push({ from: source.path, to: target, info: source.info });
      work.bytes += source.info.size;
      return;
    }
    work.folders.push(target);
    for (const entry of await readdir(source.path, { withFileTypes: true })) {
      const path = join(source.path, entry.name);
      // Links can point anywhere, even back to a folder above.
      if (entry.isSymbolicLink()) { work.skipped.push(path); continue; }
      await plan({ path, info: await stat(path) }, join(target, entry.name), work, signal);
    }
  };

  // The final name appears only when the copy is complete, also after a stop.
  const copyFile = async ({ from, to, info }, signal) => {
    const partial = join(dirname(to), `.${randomUUID()}.part`);
    try {
      await pipeline(createReadStream(from), createWriteStream(partial, { flags: 'wx' }), { signal });
      await utimes(partial, info.atime, info.mtime);
      signal.throwIfAborted();
      await rename(partial, to);
    } catch (error) {
      await rm(partial, { force: true }).catch(() => {});
      throw failure(to, error);
    }
  };

  const actions = {
    files_list: async ({ path }, signal) => {
      const [{ path: found, info }] = await existing([path], signal);
      const describe = (name, item) => ({
        name, type: item.isDirectory() ? 'folder' : 'file', ...(item.isDirectory() ? {} : { size: item.size }), modified: item.mtime.toISOString(),
      });
      if (!info.isDirectory()) return { path: found, ...describe(basename(found), info) };
      const names = await readdir(found).catch((error) => { throw failure(found, error); });
      const items = [];
      for (const name of names.sort((a, b) => a.localeCompare(b)).slice(0, MAX_LISTED)) {
        const item = await stat(join(found, name)).catch(() => null);
        if (item) items.push(describe(name, item));
      }
      return { path: found, count: names.length, items };
    },

    files_copy: async ({ from, to, rename: newName, overwrite }, signal) => {
      if (!Array.isArray(from) || !from.length) throw new Error('from must hold at least one path.');
      if (newName !== undefined && (from.length > 1 || !newName.trim() || /[\\/:*?"<>|]/.test(newName) || /^\.+$/.test(newName))) {
        throw new Error('rename must be a plain name, for a single file or folder.');
      }
      const sources = await existing(from, signal);
      const folder = resolve(await locate(to, signal));
      const work = { files: [], folders: [folder], skipped: [], bytes: 0 };
      const results = [];
      for (const source of sources) {
        const target = join(folder, newName || basename(source.path));
        if (source.info.isDirectory() ? isInside(source.path, target) : relative(source.path, target) === '') {
          throw new Error(`${source.path} cannot be copied into itself.`);
        }
        if (results.includes(target)) throw new Error(`Two sources are called ${basename(target)}. Copy them separately.`);
        results.push(target);
        await plan(source, target, work, signal);
      }

      const taken = [];
      for (const file of work.files) {
        const old = await stat(file.to).catch(() => null);
        if (old?.isDirectory()) throw new Error(`${file.to} is already a folder.`);
        if (old) taken.push(file.to);
      }
      if (taken.length && !overwrite) {
        throw new Error(`Nothing was copied, because ${taken.length} file(s) already exist: ${taken.slice(0, 5).join(', ')}. Use rename, another folder, or overwrite if the user wants them replaced.`);
      }

      for (const path of work.folders) await mkdir(path, { recursive: true }).catch((error) => { throw failure(path, error); });
      const disk = await statfs(folder).catch(() => null);
      if (disk && disk.bavail * disk.bsize < work.bytes) throw new Error('Nothing was copied: there is not enough free space on that disk.');
      let copied = 0;
      try {
        for (const file of work.files) { await copyFile(file, signal); copied += 1; }
      } catch (error) {
        throw new Error(`${error.name === 'AbortError' ? 'Stopped.' : error.message} ${copied} of ${work.files.length} files were copied.`);
      }
      return { copied, replaced: taken.length, bytes: work.bytes, results, ...(work.skipped.length ? { skipped_links: work.skipped.slice(0, 20) } : {}) };
    },

    files_to_clipboard: async ({ paths: list }, signal) => {
      if (!Array.isArray(list) || !list.length) throw new Error('paths must hold at least one path.');
      const found = (await existing(list, signal)).map(({ path }) => path);
      // The list goes through a file, so a file name never becomes part of a command line.
      const input = join(tmpdir(), `zerzura-${randomUUID()}.json`);
      await writeFile(input, JSON.stringify(found), { mode: 0o600 });
      try { await powershell(['-InputFile', input], signal); } finally { await rm(input, { force: true }); }
      return { on_clipboard: found };
    },
  };

  const run = async (owner, job) => {
    const controller = new AbortController();
    running.set(controller, owner);
    try { return await job(controller.signal); } finally { running.delete(controller); }
  };

  return {
    call: async (owner, name, args) => {
      try {
        if (!Object.hasOwn(actions, name)) throw new Error(`Unknown tool ${name}.`);
        return { isError: false, text: JSON.stringify(await run(owner, (signal) => actions[name](args, signal))) };
      } catch (error) {
        log({ event: 'files-error', tool: name });
        return { isError: true, text: error.name === 'AbortError' ? 'Stopped.' : error.message };
      }
    },
    resolveFiles: (owner, list) => run(owner, async (signal) => {
      if (!Array.isArray(list) || !list.length) throw new Error('paths must hold at least one path.');
      const found = await existing(list, signal);
      const folder = found.find(({ info }) => info.isDirectory());
      if (folder) throw new Error(`${folder.path} is a folder. Give files.`);
      return found.map(({ path }) => path);
    }),
    cancel: (owner) => { for (const [controller, holder] of running) if (holder === owner) controller.abort(); },
    stop: () => { for (const controller of running.keys()) controller.abort(); },
  };
};
