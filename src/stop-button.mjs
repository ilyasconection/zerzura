import { join } from 'node:path';
import { APP_DIR } from './config.mjs';
import { killTree, runPowerShell } from './process.mjs';

const CLICKED = 10;
const READY_TIMEOUT_MS = 20_000;

// Shows the small stop button while the assistant is working. The button is its
// own process and reports a click through its exit code, so it needs no port.
export const createStopButton = ({ config, label, onStop, log }) => {
  let button = null;
  let ready = null;
  let timer = null;
  let working = 0;

  const hide = () => {
    clearTimeout(timer);
    const old = button;
    button = null;
    if (old) killTree(old);
  };

  const show = () => {
    if (button) return ready;
    const started = runPowerShell(config, join(APP_DIR, 'windows', 'stop-button.ps1'), ['-Label', label]);
    button = started;
    ready = new Promise((resolve, reject) => {
      const fail = () => reject(new Error('The stop button could not be shown, so nothing was done.'));
      const late = setTimeout(() => { if (button === started) hide(); fail(); }, READY_TIMEOUT_MS);
      started.stdout.once('data', () => { clearTimeout(late); resolve(); });
      const ended = (code) => {
        clearTimeout(late);
        const unexpected = button === started;
        if (unexpected) button = null;
        if (code === CLICKED) onStop();
        else if (unexpected) log({ event: 'stop-button-failed', code });
        fail();
      };
      started.on('error', ended);
      started.on('exit', ended);
    });
    ready.catch(() => {});
    return ready;
  };

  // Work only starts once the button is visible. The button stays for as long as
  // any work runs, and a little longer.
  const during = async (work) => {
    working += 1;
    clearTimeout(timer);
    try {
      await show();
      return await work();
    } finally {
      working -= 1;
      if (!working && button) {
        timer = setTimeout(hide, config.buttonSeconds * 1000);
        timer.unref();
      }
    }
  };

  return { during, hide };
};
