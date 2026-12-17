#!/usr/bin/env node
// Copy the repository-root docs/*.mdx pages into Starlight's content tree.
// The copies are byte-identical; relative links are rewritten at build time
// by the remark plugin in astro.config.mjs.
import { cp, mkdir, readdir, rm } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const siteRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const repoRoot = resolve(siteRoot, '..');
const docsSource = join(repoRoot, 'docs');
const contentDocs = join(siteRoot, 'src/content/docs');

const pages = [
  'quickstart.mdx',
  'evidence-and-citations.mdx',
  'adapters.mdx',
  'probing.mdx',
  'cli-and-mcp.mdx',
  'nasca-hearts-lean.mdx',
];
const benchmarks = ['kindread.mdx', 'home-assistant.mdx'];

await mkdir(join(contentDocs, 'benchmarks'), { recursive: true });

// Remove previously generated copies (index.mdx is site-owned, not synced).
for (const name of await readdir(contentDocs)) {
  if (name.endsWith('.mdx') && name !== 'index.mdx') {
    await rm(join(contentDocs, name));
  }
}
for (const name of await readdir(join(contentDocs, 'benchmarks'))) {
  await rm(join(contentDocs, 'benchmarks', name), { recursive: true, force: true });
}

for (const name of pages) {
  await cp(join(docsSource, name), join(contentDocs, name));
}
for (const name of benchmarks) {
  await cp(join(docsSource, 'benchmarks', name), join(contentDocs, 'benchmarks', name));
}

console.log(
  `synced ${pages.length} docs pages and ${benchmarks.length} benchmark pages into site/src/content/docs`,
);
