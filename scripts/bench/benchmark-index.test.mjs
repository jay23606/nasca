// Mutation checks for the generated benchmark overview (issue #124 review):
// prose that quotes a measured number must follow the parsed data, not a
// hand-copied constant.
//
// Run with: node --test scripts/bench/benchmark-index.test.mjs
import assert from 'node:assert/strict';
import { dirname, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { collectBenchmarks } from './benchmark-data.mjs';
import { renderIndex } from './generate-benchmark-index.mjs';

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const data = await collectBenchmarks(repoRoot);

const report = (input, id) => input.reports.find((entry) => entry.id === id);

test('the observed-element prose follows the parsed evidence mix', () => {
  const input = structuredClone(data);
  const kindread = report(input, 'kindread');
  assert.ok(kindread.observed, 'Kindread evidence mix must parse');

  const previous = kindread.observed.count;
  assert.match(renderIndex(input), new RegExp(`"${previous} observed elements"`));

  kindread.observed.count = 999;
  kindread.observed.total = 4321;
  const after = renderIndex(input);
  assert.match(after, /"999 observed elements"/);
  assert.match(after, /4,321 elements in the Kindread report/);
  assert.doesNotMatch(after, new RegExp(`"${previous} observed elements"`));
});

test('the accuracy fixture count follows the aggregate table', () => {
  const input = structuredClone(data);
  const accuracy = report(input, 'accuracy').accuracy;
  assert.ok(accuracy, 'accuracy aggregate must parse');
  assert.match(renderIndex(input), new RegExp(`${accuracy.cases} fixtures`));

  accuracy.cases = 2;
  assert.match(renderIndex(input), /2 fixtures/);
});

test('the cost sentence appears only while no report records cost', () => {
  const input = structuredClone(data);
  for (const report of input.reports) {
    report.cost = { recorded: false, note: 'not recorded' };
  }
  assert.match(renderIndex(input), /Cost and time are not recorded yet for any run/);

  input.reports[0].cost = { recorded: true, items: [{ metric: 'Wall time', result: '1 s' }] };
  assert.doesNotMatch(renderIndex(input), /Cost and time are not recorded yet for any run/);
});

test('the agent-cost report records cost rows', () => {
  const cost = report(data, 'agent-cost').cost;
  assert.equal(cost.recorded, true);
  assert.ok(cost.items.some((item) => /tokens/i.test(item.metric)));
});

test('working-tree runs keep the marker even when a base commit is known', () => {
  const input = structuredClone(data);
  const express = report(input, 'express');
  assert.equal(express.nasca.workingTree, true);
  assert.ok(express.nasca.commit);
  const base = express.nasca.commit.slice(0, 7);
  assert.match(renderIndex(input), new RegExp(`working tree \\(based on @ \\\`${base}\\\`\\)`));
});
