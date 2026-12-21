// Use the same isolated 0.11 patches as Pero without changing either checkout.
import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { resolve, dirname } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
const root = dirname(fileURLToPath(import.meta.url));
const pero = resolve(process.env.PERO_PATH || resolve(homedir(), 'workspaces/pero'));
const themeCandidates = [
  resolve(pero, 'clients/web/src/theme.generated.json'),
  resolve(pero, 'web/src/theme.generated.json'),
];
process.env.PERO_THEME = themeCandidates.find((path) => existsSync(path)) || themeCandidates[0];
process.env.CARGO_TARGET_DIR ||= resolve(root, 'target');
const { prepareKit, patchedKit } = await import(pathToFileURL(resolve(pero, 'scripts/lib/gpui-kit.mjs')));
let kitRoot = patchedKit;
try {
  await prepareKit();
} catch (error) {
  kitRoot = '';
  console.error(String(error));
}
const kitVersion = kitRoot && existsSync(resolve(kitRoot, 'crates/base/Cargo.toml'))
  ? readFileSync(resolve(kitRoot, 'crates/base/Cargo.toml'), 'utf8')
  : '';
if (!/^version\s*=\s*"0\.11\.0"\s*$/m.test(kitVersion)) {
  const cached = resolve(root, 'target/patched-dependencies/gpui-kit-0.11.0-3885fb65d7d9');
  if (!existsSync(resolve(cached, 'crates/kit/Cargo.toml'))) {
    throw new Error('Memora desktop needs the gpui-kit 0.11 patched copy.');
  }
  kitRoot = cached;
}
const paths = {
  kit: 'kit',
  base: 'base',
  component: 'component',
  'component-macros': 'component-macros',
  'kit-assets': 'assets',
  webview: 'webview',
};
let patch = Object.entries(paths).flatMap(([name, path]) => [
  '--config',
  `patch.crates-io.gpui-${name}.path=${JSON.stringify(resolve(kitRoot, 'crates', path))}`,
]);
patch.push(
  '--config',
  `patch.crates-io.gpui-pre.path=${JSON.stringify(resolve(root, 'vendor/gpui-pre'))}`,
  '--config',
  `patch.crates-io.gpui-pre-apple.path=${JSON.stringify(resolve(root, 'vendor/gpui-pre-apple'))}`,
);
const result = spawnSync('cargo', [process.argv[2], ...patch, ...process.argv.slice(3)], {
  cwd: root,
  stdio: 'inherit',
});
process.exit(result.status ?? 1);
