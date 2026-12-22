import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const windows = join(dirname(fileURLToPath(import.meta.url)), '..', 'windows');

// Windows PowerShell 5.1 reads scripts without a byte order mark in the local
// code page, so any other character would turn into garbage or a parse error.
test('PowerShell scripts are plain ASCII', () => {
  for (const file of readdirSync(windows)) {
    assert.doesNotMatch(readFileSync(join(windows, file), 'latin1'), /[^\x00-\x7f]/, file);
  }
});

test('the installer copies every folder the server reads', () => {
  const copied = readFileSync(join(windows, 'install.ps1'), 'latin1').match(/foreach \(\$item in ([^)]*)\)/)[1];
  for (const item of ['src', 'windows', 'assets', 'package.json', 'package-lock.json']) assert.ok(copied.includes(`'${item}'`), item);
});
