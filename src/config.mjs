import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const APP_DIR = resolve(dirname(fileURLToPath(import.meta.url)), '..');

const DEFAULTS = {
  host: '127.0.0.1',
  port: 8791,
  language: 'en',
  powershell: 'powershell.exe',
  // Minutes without a call before the desktop agent and Chrome are shut down.
  // The MCP session itself stays valid; both start again on the next call.
  idleMinutes: 30,
  // Seconds after the last call before the stop button disappears.
  buttonSeconds: 90,
  updateTask: '',
  source: '',
  logFile: '',
  chrome: '',
  chromeArgs: [],
};

// The npm package ships a native binary per platform. Calling it directly means
// its install script never has to run and there is no launcher process in between.
const agentBinary = () => join(
  APP_DIR, 'node_modules', 'agent-desktop', 'bin',
  `agent-desktop-${process.platform}-${process.arch}${process.platform === 'win32' ? '.exe' : ''}`,
);

const readJson = (file) => JSON.parse(readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));

export const readVersion = (dir) => {
  try { return String(readJson(join(dir, 'package.json')).version || ''); } catch { return ''; }
};

export const loadConfig = (file) => {
  const config = { ...DEFAULTS, ...readJson(file) };
  config.token = readFileSync(config.tokenFile, 'utf8').trim();
  if (config.token.length < 32) throw new Error('The access token must be at least 32 characters long.');
  config.dataDir = resolve(config.dataDir || dirname(file));
  config.chromeProfile ||= join(config.dataDir, 'chrome-profile');
  config.downloadDir ||= join(config.dataDir, 'downloads');
  config.agentCommand ||= [agentBinary()];
  config.version = readVersion(APP_DIR);
  return config;
};
