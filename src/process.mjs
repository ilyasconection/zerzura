import { spawn } from 'node:child_process';

// On Windows, killing a process leaves its children running, so end the whole tree.
export const killTree = (child) => {
  if (!child?.pid || child.exitCode !== null) return;
  const direct = () => { try { child.kill('SIGKILL'); } catch {} };
  if (process.platform !== 'win32') return direct();
  spawn('taskkill', ['/T', '/F', '/PID', String(child.pid)], { stdio: 'ignore', windowsHide: true }).on('error', direct);
};

export const runPowerShell = (config, script, args) => spawn(
  config.powershell,
  ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', script, ...args, '-ParentPid', String(process.pid)],
  { stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true },
);
