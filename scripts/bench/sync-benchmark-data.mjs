#!/usr/bin/env node
// Generate site/src/data/benchmarks.json from the measured tables in
// docs/benchmarks/*.mdx. The MDX reports are the single source of truth; this
// script never invents a number.
//
// Usage:
//   node scripts/bench/sync-benchmark-data.mjs           regenerate the JSON
//   node scripts/bench/sync-benchmark-data.mjs --check   fail if it drifted
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { collectBenchmarks } from './benchmark-data.mjs';

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const outputPath = join(repoRoot, 'site/src/data/benchmarks.json');
const checkOnly = process.argv.includes('--check');

const data = await collectBenchmarks(repoRoot);
const serialized = `${JSON.stringify(data, null, 2)}\n`;

if (checkOnly) {
  let current = '';
  try {
    current = await readFile(outputPath, 'utf8');
  } catch {
    // Missing file is drift too.
  }
  if (current !== serialized) {
    console.error(
      'site/src/data/benchmarks.json is out of date with docs/benchmarks/*.mdx.\n' +
        'Run: node scripts/bench/sync-benchmark-data.mjs',
    );
    process.exit(1);
  }
  console.log('site/src/data/benchmarks.json is in sync with docs/benchmarks/*.mdx');
} else {
  await mkdir(dirname(outputPath), { recursive: true });
  await writeFile(outputPath, serialized);
  console.log(`wrote ${outputPath}`);
}
