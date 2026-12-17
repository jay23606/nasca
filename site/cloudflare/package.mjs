import { copyFile, stat, writeFile } from 'node:fs/promises';

const dist = new URL('../dist/', import.meta.url);
const site = new URL('../dist/nasca/', import.meta.url);

// Fail packaging if the Astro build did not produce the expected Starlight output.
const required = [
  'index.html',
  '404.html',
  'quickstart/index.html',
  'favicon.svg',
  'pagefind/pagefind.js',
];
for (const rel of required) {
  await stat(new URL(rel, site));
}

// Mirror Vimanam's Pages packaging pattern: dist/ is the complete deployable
// artifact, with _worker.js next to the static output.
await copyFile(new URL('./worker.mjs', import.meta.url), new URL('_worker.js', dist));
// Keep the Worker script and ignore file out of the uploaded static assets.
await writeFile(new URL('.assetsignore', dist), '_worker.js\n.assetsignore\n');

console.log('packaged Cloudflare Worker at site/dist/_worker.js');
