// Use the same isolated 0.11 patches as Pero without changing either checkout.
import { spawnSync } from 'node:child_process';
import { resolve, dirname } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
const root = dirname(fileURLToPath(import.meta.url));
const pero = resolve(process.env.PERO_PATH || resolve(process.env.HOME, 'workspaces/pero'));
process.env.PERO_THEME = resolve(pero, 'clients/web/src/theme.generated.json');
process.env.CARGO_TARGET_DIR ||= resolve(root, 'target');
const { prepareKit, patchedKit } = await import(pathToFileURL(resolve(pero, 'scripts/lib/gpui-kit.mjs')));
await prepareKit();
const paths = {
  kit: 'kit',
  base: 'base',
  component: 'component',
  'component-macros': 'component-macros',
  'kit-assets': 'assets',
  webview: 'webview',
};
const patch = Object.entries(paths).flatMap(([name, path]) => [
  '--config',
  `patch.crates-io.gpui-${name}.path=${JSON.stringify(resolve(patchedKit, 'crates', path))}`,
]);
const result = spawnSync('cargo', [process.argv[2], ...patch, ...process.argv.slice(3)], {
  cwd: root,
  stdio: 'inherit',
});
process.exit(result.status ?? 1);
