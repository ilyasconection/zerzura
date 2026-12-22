import { spawn } from 'node:child_process';
import { readVersion } from './config.mjs';

const isNewer = (candidate, current) => {
  const parse = (version) => version.split('.').map(Number);
  const [a, b] = [parse(candidate), parse(current)];
  for (let i = 0; i < 3; i++) if ((a[i] || 0) !== (b[i] || 0)) return (a[i] || 0) > (b[i] || 0);
  return false;
};

// Offers a newer version found in the source folder. Installing takes a click on
// the screen, so a change in that folder never replaces the running program,
// stop button included, without the user seeing it.
export const createUpdater = ({ config, strings, ask, log, run = spawn }) => {
  let offered = '';
  return async () => {
    if (!config.source || !config.updateTask || ask.isOpen()) return;
    const version = readVersion(config.source);
    if (!/^\d+\.\d+\.\d+$/.test(version) || version === offered || !isNewer(version, config.version)) return;
    offered = version;
    const answer = await ask.show({ question: strings.update(version), choices: [strings.install, strings.later] });
    log({ event: 'update-offered', version, accepted: answer.choice === strings.install });
    if (answer.choice !== strings.install) return;
    // A separate scheduled task runs the installer, because the installer has to end this process.
    run('schtasks', ['/run', '/tn', config.updateTask], { stdio: 'ignore', windowsHide: true }).on('error', () => log({ event: 'update-failed' }));
  };
};
