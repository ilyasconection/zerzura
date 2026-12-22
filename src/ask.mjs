import { randomUUID } from 'node:crypto';
import { readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { APP_DIR } from './config.mjs';
import { killTree, runPowerShell } from './process.mjs';

export const ASK_TOOL = {
  name: 'ask_user',
  description: 'Show the user a question in a small window on their screen and wait for the answer. Use it for a real decision, or when the user has to do something themselves. A closed window or a timeout is not a yes.',
  inputSchema: {
    type: 'object',
    properties: {
      question: { type: 'string', minLength: 1, maxLength: 600 },
      choices: { type: 'array', items: { type: 'string', minLength: 1, maxLength: 40 }, minItems: 2, maxItems: 4, description: 'Buttons to show. Default: yes and no.' },
      allow_text: { type: 'boolean', description: 'Also show a field for a short typed answer.' },
      read_aloud: { type: 'boolean', description: 'Read the question aloud when a matching Windows voice is installed.' },
      timeout_seconds: { type: 'integer', minimum: 15, maximum: 900, default: 300 },
    },
    required: ['question'],
    additionalProperties: false,
  },
};

const readAnswer = (file) => {
  try { return JSON.parse(readFileSync(file, 'utf8').replace(/^\uFEFF/, '')); } catch { return { result: 'failed' }; }
};

const problemWith = ({ question, choices, timeout_seconds: seconds }) => {
  if (typeof question !== 'string' || !question.trim() || question.length > 600) return 'question must be 1 to 600 characters';
  if (choices !== undefined) {
    if (!Array.isArray(choices) || choices.length < 2 || choices.length > 4) return 'choices must hold 2 to 4 items';
    if (choices.some((c) => typeof c !== 'string' || !c.trim() || c.length > 40)) return 'each choice must be 1 to 40 characters';
  }
  if (seconds !== undefined && !(Number.isInteger(seconds) && seconds >= 15 && seconds <= 900)) return 'timeout_seconds must be 15 to 900';
  return null;
};

export const createAsk = ({ config, strings }) => {
  let open = null;

  // Resolves to { result: 'choice' | 'text' | 'closed' | 'timeout' | 'failed', choice?, text? }.
  const show = ({ question, choices, allow_text: allowText, read_aloud: readAloud, timeout_seconds: seconds = 300 }) => new Promise((resolve) => {
    // The question goes through a file, so its text never becomes part of a command line.
    const base = join(tmpdir(), `zerzura-${randomUUID()}`);
    const input = `${base}-in.json`;
    const output = `${base}-out.json`;
    writeFileSync(input, JSON.stringify({
      title: strings.askTitle,
      send: strings.send,
      question: question.trim(),
      choices: choices || [strings.yes, strings.no],
      allowText: Boolean(allowText),
      readAloud: Boolean(readAloud),
      timeoutSeconds: seconds,
    }), { mode: 0o600 });
    const child = runPowerShell(config, join(APP_DIR, 'windows', 'ask.ps1'), ['-InputFile', input, '-OutputFile', output]);
    child.stdout.resume();
    open = child;
    let done = false;
    const finish = (answer) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      if (open === child) open = null;
      const value = answer || readAnswer(output);
      rmSync(input, { force: true });
      rmSync(output, { force: true });
      resolve(value);
    };
    const timer = setTimeout(() => { killTree(child); finish({ result: 'timeout' }); }, (seconds + 20) * 1000);
    child.on('error', () => finish({ result: 'failed' }));
    child.on('close', () => finish());
  });

  const text = ({ result, choice, text: typed }) => {
    if (result === 'choice') return `The user chose: "${choice}"${typed ? `, and wrote: "${typed}"` : ''}`;
    if (result === 'text') return `The user wrote: "${typed}"`;
    if (result === 'closed') return 'The user closed the window without answering. Do not go ahead with what you asked about.';
    if (result === 'timeout') return 'No answer in time. Do not go ahead with what you asked about.';
    return 'The question window could not be shown. Ask in the chat instead.';
  };

  return {
    show,
    isOpen: () => Boolean(open),
    call: async (args) => {
      const problem = problemWith(args);
      if (problem) return { isError: true, text: `Invalid arguments: ${problem}.` };
      if (open) return { isError: true, text: 'Another question is still waiting for an answer.' };
      const answer = await show(args);
      return { isError: answer.result === 'failed', text: text(answer) };
    },
    cancel: () => { if (open) killTree(open); },
  };
};
