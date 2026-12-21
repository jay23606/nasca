#!/usr/bin/env node
// Generate the data behind the landing page's source-to-contract demo.
//
// The single input is the recorded `nasca demo` narration in
// tests/fixtures/demo/expected.txt (kept honest by tests/demo.rs, which asserts
// the snapshot equals a real run). The fixture sources are the same files the
// demo embeds at compile time. Nothing here re-implements Nasca: every state,
// drop reason, grade and stale citation is parsed from the recorded output, so
// the widget can only show what a real run produced.
//
// Usage:
//   node scripts/sync-demo-data.mjs           regenerate src/data/demo.json
//   node scripts/sync-demo-data.mjs --check   fail if the committed data drifted
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const siteRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const repoRoot = resolve(siteRoot, '..');
const snapshotPath = join(repoRoot, 'tests/fixtures/demo/expected.txt');
const fixtureRoot = join(repoRoot, 'src/demo/fixture/repo');
const outputPath = join(siteRoot, 'src/data/demo.json');
const checkOnly = process.argv.includes('--check');

const STAGE_IDS = new Map([
  ['init', 'init'],
  ['discover', 'discover'],
  ['schemas (shared components)', 'schemas'],
  ['routes (operations)', 'routes'],
  ['probe (loopback fixture server)', 'probe'],
  ['assemble', 'assemble'],
  ['report', 'report'],
  ['source drift (re-verification)', 'source-drift'],
  ['explain GET /users/{id}', 'explain'],
  ['next steps', 'next-steps'],
]);

/** Split `nasca demo` narration into stages, undoing the two-space indent. */
function parseStages(text) {
  const stages = [];
  let current = null;
  for (const line of text.split('\n')) {
    const heading = /^\[(\d+)\/(\d+)\] (.*)$/.exec(line);
    if (heading) {
      const id = STAGE_IDS.get(heading[3]);
      if (!id) throw new Error(`unrecognized demo stage heading: ${heading[3]}`);
      current = {
        index: Number(heading[1]),
        total: Number(heading[2]),
        heading: heading[3],
        id,
        lines: [],
      };
      stages.push(current);
      continue;
    }
    if (!current) continue;
    current.lines.push(line.startsWith('  ') ? line.slice(2) : line);
  }
  for (const stage of stages) {
    while (stage.lines.length && stage.lines[stage.lines.length - 1] === '') stage.lines.pop();
  }
  const missing = [...STAGE_IDS.values()].filter(
    (id) => !stages.some((stage) => stage.id === id),
  );
  if (missing.length > 0) {
    throw new Error(`demo snapshot is missing stage(s): ${missing.join(', ')}`);
  }
  return stages;
}

function stageOf(stages, id) {
  const stage = stages.find((candidate) => candidate.id === id);
  if (!stage) throw new Error(`demo snapshot has no ${id} stage`);
  return stage;
}

/** Escape one YAML/JSON pointer path segment. */
function escapeSegment(segment) {
  return String(segment).replaceAll('~', '~0').replaceAll('/', '~1');
}

function joinPointer(parent, segment) {
  return parent ? `${parent}/${escapeSegment(segment)}` : escapeSegment(segment);
}

/** `key: value`, `"quoted key": value`, or `key:`. */
function parseKeyValue(text) {
  const match = /^(?:"((?:[^"\\]|\\.)*)"|'([^']*)'|([^:#]+?)):(?:\s+(.*))?$/.exec(text);
  if (!match) return null;
  const rawKey = match[1] ?? match[2] ?? match[3];
  const key = match[1] ? rawKey.replace(/\\(.)/g, '$1') : rawKey.trim();
  return { key, value: match[4] ?? '' };
}

/**
 * Annotate each line of the assembled openapi.yaml with the JSON Pointer path
 * of the key (or sequence item) it declares. The emitter writes a small,
 * regular subset of YAML (two-space indent, no block scalars), which is all
 * this walker needs to understand.
 */
function annotateYaml(text) {
  const lines = [];
  // Open containers: a mapping key with a block value, or a sequence item.
  const frames = [];
  for (const raw of text.split('\n')) {
    const indent = raw.length - raw.trimStart().length;
    const content = raw.slice(indent);
    if (!content || content.startsWith('#')) {
      lines.push({ text: raw, ptr: null });
      continue;
    }
    while (frames.length && indent <= frames[frames.length - 1].indent) frames.pop();
    const parent = frames[frames.length - 1];
    const parentPtr = parent?.ptr ?? '';

    if (content.startsWith('- ')) {
      const index = parent ? parent.nextIndex++ : 0;
      const itemPtr = joinPointer(parentPtr, String(index));
      const rest = content.slice(2);
      const entry = parseKeyValue(rest);
      lines.push({ text: raw, ptr: itemPtr });
      if (entry) {
        frames.push({ indent, ptr: itemPtr, nextIndex: 0 });
        // The inline key shares the item's line but its children (if any)
        // start two columns deeper.
        frames.push({ indent: indent + 2, ptr: joinPointer(itemPtr, entry.key), nextIndex: 0 });
      }
      continue;
    }

    const entry = parseKeyValue(content);
    if (!entry) {
      lines.push({ text: raw, ptr: parentPtr || null });
      continue;
    }
    const ptr = joinPointer(parentPtr, entry.key);
    lines.push({ text: raw, ptr });
    if (entry.value === '') frames.push({ indent, ptr, nextIndex: 0 });
  }
  return lines;
}

/**
 * Normalize an evidence pointer onto the YAML tree. Evidence uses
 * `/paths/GET ~1users~1{id}` for an operation, while the document nests the
 * path before the method: `paths -> /users/{id} -> get`.
 */
function evidenceYamlPointer(pointer) {
  const segments = pointer
    .split('/')
    .slice(1)
    .map((segment) => segment.replaceAll('~1', '/').replaceAll('~0', '~'));
  if (segments[0] === 'paths' && segments[1]) {
    const operation = /^([A-Z]+) (.*)$/.exec(segments[1]);
    if (operation) segments.splice(1, 1, operation[2], operation[1].toLowerCase());
  }
  return segments.map(escapeSegment).join('/');
}

function matchYamlPointer(target, candidates) {
  if (candidates.has(target)) return target;
  let best = null;
  for (const candidate of candidates) {
    if (target.startsWith(`${candidate}/`) && (!best || candidate.length > best.length)) {
      best = candidate;
    }
  }
  return best;
}

function parseEvidenceLine(line) {
  const match = /^(.*) \[([^\]]+)\](?: (\S+))?$/.exec(line);
  if (!match) throw new Error(`unrecognized evidence line: ${line}`);
  const citation = match[3] ? /^(.+):(\d+)$/.exec(match[3]) : null;
  return {
    pointer: match[1],
    grade: match[2],
    citation: citation ? { file: citation[1], line: Number(citation[2]) } : null,
  };
}

function parseRouteAttempts(lines) {
  const attempts = [];
  let pending = null;
  for (const raw of lines) {
    const line = raw.trim();
    let match = /^prerecorded draft \(deliberately invalid\): route (.*)$/.exec(line);
    if (match) {
      pending = { target: match[1], status: 'rejected', drops: [], notes: [] };
      attempts.push(pending);
      continue;
    }
    match = /^gate rejected: (\S+) (.*) -> (\S+)$/.exec(line);
    if (match) {
      pending?.drops.push({ kind: match[1], pointer: match[2], reason: match[3] });
      continue;
    }
    if (/^the task stays claimed/.test(line)) {
      pending?.notes.push(line);
      continue;
    }
    match = /^prerecorded draft: route (.*) -> kept (\d+) dropped (\d+) \(task (.*)\)$/.exec(line);
    if (match) {
      attempts.push({
        target: match[1],
        status: 'kept',
        kept: Number(match[2]),
        dropped: Number(match[3]),
        taskStatus: match[4],
        drops: [],
        notes: [],
      });
      pending = null;
    }
  }
  return attempts;
}

function parseReport(lines) {
  const report = { lines };
  for (const line of lines) {
    let match =
      /^route coverage: total=(\d+) done=(\d+) pending=(\d+) claimed=(\d+) excluded=(\d+)(?: unaccounted=(\d+))?$/.exec(
        line,
      );
    if (match) {
      report.routeCoverage = {
        total: Number(match[1]),
        done: Number(match[2]),
        pending: Number(match[3]),
        claimed: Number(match[4]),
        excluded: Number(match[5]),
        unaccounted: Number(match[6] ?? 0),
      };
      continue;
    }
    match = /^drop rate: dropped=(\d+) kept=(\d+) proposed=(\d+) \((\d+) bp\)$/.exec(line);
    if (match) {
      report.dropRate = {
        dropped: Number(match[1]),
        kept: Number(match[2]),
        proposed: Number(match[3]),
        basisPoints: Number(match[4]),
      };
      continue;
    }
    match = /^ {2}by drop reason: (.*)$/.exec(line);
    if (match) {
      report.byDropReason = Object.fromEntries(
        match[1]
          .split(', ')
          .filter((entry) => entry !== '(none)')
          .map((entry) => {
            const [reason, count] = entry.split('=');
            return [reason, Number(count)];
          }),
      );
      continue;
    }
    match =
      /^evidence mix: total=(\d+) static=(\d+) cited=(\d+) inferred=(\d+) observed=(\d+)$/.exec(
        line,
      );
    if (match) {
      report.evidenceMix = {
        total: Number(match[1]),
        static: Number(match[2]),
        cited: Number(match[3]),
        inferred: Number(match[4]),
        observed: Number(match[5]),
      };
    }
  }
  return report;
}

function parseEdit(lines) {
  const edit = { stale: [], lines: [], restored: false };
  for (const line of lines) {
    let match = /^edited the fixture copy: (\S+) `(.*)` -> `(.*)`$/.exec(line);
    if (match) {
      edit.file = match[1];
      edit.from = match[2];
      edit.to = match[3];
      continue;
    }
    match = /^verify: checked (\d+) elements, (\d+) still valid, (\d+) stale, (\d+) observed resets$/.exec(
      line,
    );
    if (match) {
      edit.checked = Number(match[1]);
      edit.valid = Number(match[2]);
      edit.staleCount = Number(match[3]);
      edit.observedResets = Number(match[4]);
      continue;
    }
    // The task id may contain spaces (`route:GET /users/{id}`); the element
    // kind and the pointer token never do, so anchor on the fixed suffix.
    match = /^ {2}stale: (.+) (\S+) (\S+): (\S+)$/.exec(line);
    if (match) {
      edit.stale.push({
        task: match[1],
        kind: match[2],
        pointer: match[3],
        reason: match[4],
      });
      continue;
    }
    match = /^ {2}would requeue: (.*) \((.*)\)$/.exec(line);
    if (match) {
      edit.requeuedTasks = match[1].split(', ');
      edit.requeueTaskIds = match[2].split(', ');
      continue;
    }
    if (line.startsWith('source restored:')) edit.restored = true;
  }
  return edit;
}

function parseExplain(lines) {
  const explain = { target: null, resolved: null, task: null, evidence: [], drops: [] };
  let inDrops = false;
  for (const raw of lines) {
    const line = raw.trim();
    let match = /^target: (.*) \(resolved: (yes|no)\)$/.exec(line);
    if (match) {
      explain.target = match[1];
      explain.resolved = match[2] === 'yes';
      continue;
    }
    match = /^task: (.*)$/.exec(line);
    if (match) {
      explain.task = match[1];
      continue;
    }
    if (/^evidence: \d+ elements$/.test(line)) continue;
    if (/^drops: \d+$/.test(line)) {
      inDrops = true;
      continue;
    }
    if (inDrops) {
      match = /^(.*) (\S+) (\S+)$/.exec(line);
      if (match) explain.drops.push({ pointer: match[1], kind: match[2], reason: match[3] });
      continue;
    }
    match = /^(.*?) \[([^\]]+)\] (\S+) \((\S+)\)(?: (\S+))?$/.exec(line);
    if (match) {
      const citation = match[5] ? /^(.+):(\d+)$/.exec(match[5]) : null;
      explain.evidence.push({
        pointer: match[1],
        kind: match[2],
        grade: match[3],
        sourceStage: match[4],
        citation: citation ? { file: citation[1], line: Number(citation[2]) } : null,
      });
    }
  }
  return explain;
}

const snapshot = await readFile(snapshotPath, 'utf8');
const stages = parseStages(snapshot);

const assemble = stageOf(stages, 'assemble');
const yamlMarker = assemble.lines.indexOf('--- openapi.yaml ---');
const evidenceMarker = assemble.lines.indexOf('--- evidence.json (elements) ---');
if (yamlMarker < 0 || evidenceMarker < 0) {
  throw new Error('assemble stage no longer contains the openapi/evidence markers');
}
const openapiText = assemble.lines
  .slice(yamlMarker + 1, evidenceMarker)
  .join('\n')
  .replace(/\n+$/, '');
const openapiLines = annotateYaml(openapiText);
const yamlPointers = new Set(openapiLines.map((line) => line.ptr).filter(Boolean));

const evidence = assemble.lines
  .slice(evidenceMarker + 1)
  .filter((line) => line.trim() !== '')
  .map(parseEvidenceLine)
  .map((element) => ({
    ...element,
    yamlPtr: matchYamlPointer(evidenceYamlPointer(element.pointer), yamlPointers),
  }));

const unmatched = evidence.filter((element) => !element.yamlPtr);
if (unmatched.length > 0) {
  throw new Error(
    `${unmatched.length} evidence element(s) have no OpenAPI line: ${unmatched
      .map((element) => element.pointer)
      .join(', ')}`,
  );
}

const edit = parseEdit(stageOf(stages, 'source-drift').lines);
const explain = parseExplain(stageOf(stages, 'explain').lines);
const routes = parseRouteAttempts(stageOf(stages, 'routes').lines);
const report = parseReport(stageOf(stages, 'report').lines);

const assembleLine = /^wrote openapi\.yaml: (\d+) paths, (\d+) operations, (\d+) component schemas$/.exec(
  assemble.lines[0] ?? '',
);
const assembleEvidence = /^wrote evidence\.json: (\d+) elements$/.exec(assemble.lines[1] ?? '');
if (!assembleLine || !assembleEvidence) {
  throw new Error('assemble stage no longer starts with the openapi/evidence write summary');
}
const assembled = {
  paths: Number(assembleLine[1]),
  operations: Number(assembleLine[2]),
  schemas: Number(assembleLine[3]),
  evidenceElements: Number(assembleEvidence[1]),
};

if (openapiLines.length === 0) {
  throw new Error('assembled openapi.yaml is empty');
}
if (evidence.length !== assembled.evidenceElements) {
  throw new Error(
    `evidence table has ${evidence.length} elements but assemble reported ${assembled.evidenceElements}`,
  );
}
if (!report.routeCoverage || !report.dropRate || !report.evidenceMix) {
  throw new Error('report stage is missing route coverage, drop rate, or evidence mix');
}
if (report.evidenceMix.total !== evidence.length) {
  throw new Error(
    `report evidence mix totals ${report.evidenceMix.total} but the evidence table has ${evidence.length}`,
  );
}

if (routes.length === 0) throw new Error('routes stage has no draft attempts');
for (const attempt of routes) {
  if (!attempt.target) throw new Error('routes stage has an attempt without a target');
  if (attempt.status === 'rejected') {
    if (attempt.drops.length === 0) {
      throw new Error(`${attempt.target}: rejected attempt has no drop`);
    }
    for (const drop of attempt.drops) {
      if (!drop.kind || !drop.pointer || !drop.reason) {
        throw new Error(`${attempt.target}: incomplete drop ${JSON.stringify(drop)}`);
      }
    }
  } else if (attempt.status === 'kept') {
    if (
      !Number.isInteger(attempt.kept) ||
      !Number.isInteger(attempt.dropped) ||
      !attempt.taskStatus
    ) {
      throw new Error(`${attempt.target}: kept attempt is missing its counts or task status`);
    }
  } else {
    throw new Error(`${attempt.target}: unknown attempt status ${attempt.status}`);
  }
}
const rejectedDrops = routes
  .filter((attempt) => attempt.status === 'rejected')
  .reduce((total, attempt) => total + attempt.drops.length, 0);
if (rejectedDrops !== report.dropRate.dropped) {
  throw new Error(
    `${rejectedDrops} rejected draft element(s) but the report counts ${report.dropRate.dropped} drops`,
  );
}
const keptAttempts = routes.filter((attempt) => attempt.status === 'kept').length;
if (keptAttempts !== report.routeCoverage.done) {
  throw new Error(
    `${keptAttempts} corrected route draft(s) but route coverage reports ${report.routeCoverage.done} done`,
  );
}

for (const field of [
  'file',
  'from',
  'to',
  'checked',
  'valid',
  'staleCount',
  'observedResets',
  'requeuedTasks',
  'requeueTaskIds',
]) {
  if (edit[field] === undefined) {
    throw new Error(`source-drift stage is missing ${field}`);
  }
}
if (edit.stale.length !== edit.staleCount) {
  throw new Error(
    `source-drift lists ${edit.stale.length} stale element(s) but reports ${edit.staleCount}`,
  );
}
if (edit.requeuedTasks.length === 0) {
  throw new Error('source-drift reports no requeued task');
}
if (edit.requeuedTasks.length !== edit.requeueTaskIds.length) {
  throw new Error('source-drift requeue task names and ids disagree in length');
}

if (
  !explain.target ||
  typeof explain.resolved !== 'boolean' ||
  !explain.task ||
  explain.evidence.length === 0
) {
  throw new Error('explain stage is missing its target, task, resolution, or evidence');
}
for (const element of explain.evidence) {
  if (!evidence.some((candidate) => candidate.pointer === element.pointer)) {
    throw new Error(`explain mentions ${element.pointer}, which is not in the assembled evidence`);
  }
}

const sourceFiles = [];
for (const path of ['src/main.rs', 'src/models.rs']) {
  const contents = await readFile(join(fixtureRoot, path), 'utf8');
  sourceFiles.push({ path, lines: contents.replace(/\n$/, '').split('\n') });
}
const editedFile = sourceFiles.find((file) => file.path === edit.file);
if (!editedFile) {
  throw new Error(`edited file ${edit.file} is not one of the embedded fixture sources`);
}
edit.lines = editedFile.lines
  .map((line, index) => (line.includes(edit.from) ? index + 1 : null))
  .filter((line) => line !== null);

for (const element of evidence) {
  if (!element.citation) continue;
  const file = sourceFiles.find((candidate) => candidate.path === element.citation.file);
  if (!file || element.citation.line > file.lines.length) {
    throw new Error(
      `${element.pointer} cites ${element.citation.file}:${element.citation.line}, which is not in the fixture source`,
    );
  }
}
if (edit.lines.length === 0) {
  throw new Error(`fixture no longer contains ${JSON.stringify(edit.from)} in ${edit.file}`);
}
const stalePointers = new Set(edit.stale.map((entry) => entry.pointer));
for (const element of evidence) {
  if (!stalePointers.has(element.pointer)) continue;
  if (element.citation && !edit.lines.includes(element.citation.line)) {
    throw new Error(
      `${element.pointer} is stale at line ${element.citation.line}, but the edited lines are ${edit.lines.join(', ')}`,
    );
  }
}

const data = {
  meta: {
    source: 'tests/fixtures/demo/expected.txt',
    fixture: 'demo-users-api',
    command: 'nasca demo',
  },
  source: { files: sourceFiles },
  openapi: { text: openapiText, lines: openapiLines },
  evidence,
  routes,
  edit,
  explain,
  report,
  assembled,
  stages: stages.map(({ index, total, heading, id, lines }) => ({
    index,
    total,
    heading,
    id,
    lines,
  })),
};

const rendered = `${JSON.stringify(data, null, 2)}\n`;
if (checkOnly) {
  let committed = '';
  try {
    committed = await readFile(outputPath, 'utf8');
  } catch {
    committed = '';
  }
  if (committed !== rendered) {
    console.error(
      'site/src/data/demo.json is out of date with the demo inputs',
    );
    console.error(
      '(tests/fixtures/demo/expected.txt and src/demo/fixture/repo/)',
    );
    console.error('regenerate it with: node site/scripts/sync-demo-data.mjs');
    process.exit(1);
  }
  console.log('demo widget data matches the recorded demo snapshot');
} else {
  await mkdir(dirname(outputPath), { recursive: true });
  await writeFile(outputPath, rendered);
  console.log(
    `wrote site/src/data/demo.json (${evidence.length} evidence elements, ${openapiLines.length} OpenAPI lines)`,
  );
}
