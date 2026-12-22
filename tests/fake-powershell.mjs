#!/usr/bin/env node
// Stands in for powershell.exe. What it does is chosen by files in TEST_DIR.
import { appendFileSync, existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const dir = process.env.TEST_DIR;
const args = process.argv.slice(2);
const value = (name) => args[args.indexOf(name) + 1];
const script = value('-File');
appendFileSync(join(dir, 'powershell.log'), `${script.split('/').pop()} ${process.pid}\n`);

if (script.endsWith('stop-button.ps1')) {
  if (existsSync(join(dir, 'broken'))) process.exit(1);
  console.log('ready');
  setInterval(() => { if (existsSync(join(dir, 'click'))) process.exit(10); }, 20);
} else if (script.endsWith('files.ps1')) {
  if (args.includes('-InputFile')) writeFileSync(join(dir, 'clipboard.json'), readFileSync(value('-InputFile')));
  else console.log(JSON.stringify({ Desktop: join(dir, 'OneDrive', 'Desktop'), Downloads: join(dir, 'Downloads') }));
} else {
  writeFileSync(join(dir, 'question.json'), readFileSync(value('-InputFile')));
  setInterval(() => {
    if (!existsSync(join(dir, 'answer.json'))) return;
    writeFileSync(value('-OutputFile'), readFileSync(join(dir, 'answer.json')));
    process.exit(0);
  }, 20);
}
