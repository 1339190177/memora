#!/usr/bin/env node
const { spawn } = require('node:child_process');
const { join } = require('node:path');
const platform = process.platform + '-' + process.arch;
const executable = process.platform === 'win32' ? 'memora.exe' : 'memora';
const child = spawn(join(__dirname, 'vendor', platform, executable), process.argv.slice(2), {
  stdio: 'inherit',
});
child.on('error', error => {
  console.error('Cannot launch Memora for ' + platform + ' (' + error.code + '). Check the native binary and system requirements.');
  process.exitCode = 1;
});
for (const signal of ['SIGINT', 'SIGTERM']) {
  process.once(signal, () => child.kill(signal));
}
child.on('exit', (code, signal) => {
  process.exitCode = code ?? (signal === 'SIGINT' ? 130 : 143);
});
