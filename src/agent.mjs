import { spawn } from 'node:child_process';
import { killTree } from './process.mjs';

const START_TIMEOUT_MS = 20_000;
const CALL_TIMEOUT_MS = 180_000;
const RETRY_DELAY_MS = 500;
const TYPING_INTERVAL_MS = 15;

const CURSOR = {
  size: 1, fill: '#FFFFFF', rim: '#111318', accent: '#4299FF',
  dwell_ms: 40, travel_ms: '110,300', tremor: 0.3, overshoot: 0.02, bow: 0.8,
};

export class AgentStopped extends Error {
  constructor(message = 'The desktop agent was stopped.') { super(message); }
}

const envelopeOf = (result) => {
  if (result?.structuredContent) return result.structuredContent;
  try { return JSON.parse(result?.content?.[0]?.text); } catch { return null; }
};

// True only when the agent itself reports that nothing was sent to the app.
export const canRetry = (result) => {
  const error = envelopeOf(result)?.error;
  return error?.code === 'STALE_REF'
    && error.disposition?.delivery === 'not_delivered'
    && error.disposition?.retry === 'safe';
};

// Text sent in one burst can arrive garbled, for example in Notepad, so it is
// typed key by key unless the caller chose an interval.
const typeSteadily = (name, args) => {
  const steady = (typing) => {
    // Typing key by key drops line breaks. They are not turned into Enter here, because Enter sends the message in chat apps.
    if (/[\r\n]/.test(typing?.text)) throw new Error('Nothing was typed: desktop_type cannot type line breaks. Use desktop_set_value, or type each line and press return (shift+return in chat apps) in between.');
    return { interval_ms: TYPING_INTERVAL_MS, ...typing };
  };
  if (name === 'desktop_type') return steady(args);
  if (name !== 'desktop_batch') return args;
  let commands;
  try { commands = JSON.parse(args.commands_json); } catch { return args; }
  if (!Array.isArray(commands)) return args;
  return { ...args, commands_json: JSON.stringify(commands.map((entry) => (entry?.command === 'type' ? { ...entry, args: steady(entry.args) } : entry))) };
};

// Owns one `agent-desktop mcp` process. It starts on demand, and can be stopped
// and started again; close() ends it for good.
export const createAgent = ({ command, log, callTimeoutMs = CALL_TIMEOUT_MS }) => {
  let child = null;
  let ready = null;
  let cursor = null;
  let closed = false;
  let nextId = 0;
  const pending = new Map();

  const settleAll = (error) => {
    for (const { reject, timer } of pending.values()) { clearTimeout(timer); reject(error); }
    pending.clear();
  };

  const send = (message) => child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`);

  const request = (method, params, timeout = callTimeoutMs) => new Promise((resolve, reject) => {
    if (!child) return reject(new AgentStopped());
    const id = ++nextId;
    const timer = setTimeout(() => {
      // Ends the agent too: otherwise it could keep typing after the stop button is gone.
      stop(new Error('The desktop agent did not answer in time and was stopped. The action may be partly done.'));
    }, timeout);
    pending.set(id, { resolve, reject, timer });
    send({ id, method, params });
  });

  const receive = (line) => {
    let message;
    try { message = JSON.parse(line); } catch { return; }
    const waiting = pending.get(message.id);
    if (!waiting) return;
    pending.delete(message.id);
    clearTimeout(waiting.timer);
    if (message.error) waiting.reject(new Error(message.error.message || 'The desktop agent reported an error.'));
    else waiting.resolve(message.result);
  };

  const stop = (error = new AgentStopped()) => {
    const old = child;
    child = null;
    ready = null;
    cursor = null;
    settleAll(error);
    if (old) killTree(old);
  };

  const start = () => {
    if (closed) return Promise.reject(new AgentStopped());
    if (ready) return ready;
    const [file, ...args] = command;
    // --headed permits real mouse and keyboard input and bringing windows forward.
    const started = spawn(file, [...args, 'mcp', '--headed'], { stdio: ['pipe', 'pipe', 'ignore'], windowsHide: true });
    child = started;
    let rest = '';
    started.stdout.setEncoding('utf8');
    started.stdout.on('data', (chunk) => {
      const lines = (rest + chunk).split('\n');
      rest = lines.pop();
      lines.forEach(receive);
    });
    started.stdin.on('error', () => {});
    const ended = (reason) => { if (child === started) stop(new Error(`The desktop agent ended: ${reason}`)); };
    started.on('error', (error) => ended(error.message));
    started.on('exit', (code) => ended(`exit code ${code}`));
    ready = (async () => {
      await request('initialize', {
        protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'zerzura', version: '1' },
      }, START_TIMEOUT_MS);
      send({ method: 'notifications/initialized' });
    })();
    ready.catch(() => { if (child === started) stop(); });
    return ready;
  };

  const showCursor = async () => {
    const callOk = async (name, args) => {
      const result = await request('tools/call', { name, arguments: args }, START_TIMEOUT_MS);
      if (result?.isError) throw new Error(`${name} failed`);
    };
    try {
      await callOk('desktop_session_start', { cursor: true, no_trace: true, name: 'zerzura' });
      await callOk('desktop_cursor_overlay_enable', CURSOR);
    } catch (error) {
      if (error instanceof AgentStopped) throw error;
      // A missing cursor overlay is cosmetic, so the call itself still goes ahead.
      log({ event: 'cursor-overlay-failed' });
    }
  };

  return {
    listTools: async () => {
      await start();
      return (await request('tools/list', {}, START_TIMEOUT_MS)).tools;
    },
    call: async (name, args) => {
      await start();
      await (cursor ||= showCursor());
      const params = { name, arguments: typeSteadily(name, args) };
      const result = await request('tools/call', params);
      if (!canRetry(result)) return result;
      await new Promise((resolve) => setTimeout(resolve, RETRY_DELAY_MS));
      return request('tools/call', params);
    },
    stop,
    close: () => { closed = true; stop(); },
  };
};
