import { copyFileSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('.', import.meta.url));
const os = {win32: 'windows', linux: 'linux', darwin: 'macos'}[process.platform];
if (!os || process.arch !== 'x64') throw new Error('Expected a supported x86_64 host');
const binary = os === 'windows' ? 'astra-music.exe' : 'astra-music';
const profile = process.argv[2] ?? 'release';
if (!['debug', 'release'].includes(profile)) throw new Error('Expected debug or release');
const output = join(root, 'target', 'package-' + os);
mkdirSync(join(output, 'bin'), {recursive: true});
mkdirSync(join(output, 'ui'), {recursive: true});
mkdirSync(join(output, 'locales'), {recursive: true});
copyFileSync(join(root, 'icon.png'), join(output, 'icon.png'));
copyFileSync(join(root, 'locales.lock.json'), join(output, 'locales.lock.json'));
for (const name of readdirSync(join(root, 'locales'))) {
  copyFileSync(join(root, 'locales', name), join(output, 'locales', name));
}
copyFileSync(join(root, 'target', profile, binary), join(output, 'bin', binary));
for (const name of readdirSync(join(root, 'ui'))) {
  copyFileSync(join(root, 'ui', name), join(output, 'ui', name));
}
const manifest = readFileSync(join(root, 'plugin.toml'), 'utf8')
  .replace('target/release/astra-music', './bin/' + binary)
  .replace(/^os = .*$/m, 'os = ["' + os + '"]');
writeFileSync(join(output, 'plugin.toml'), manifest);
console.log(output);
