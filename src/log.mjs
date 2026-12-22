import { appendFileSync, mkdirSync, renameSync, statSync } from 'node:fs';
import { dirname } from 'node:path';

const MAX_BYTES = 5_000_000;

// Records what was called and when, never what was on the screen or typed.
export const createLog = (file) => {
  if (!file) return () => {};
  try { mkdirSync(dirname(file), { recursive: true }); } catch {}
  return (entry) => {
    try {
      try { if (statSync(file).size > MAX_BYTES) renameSync(file, `${file}.old`); } catch {}
      appendFileSync(file, `${JSON.stringify({ time: new Date().toISOString(), ...entry })}\n`);
    } catch {}
  };
};
