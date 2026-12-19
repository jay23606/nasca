// Unit tests for the agent-cost metric computation (issue #120).
//
// Run with: node --test scripts/bench/agent-cost.test.mjs
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  aggregateRecords,
  approxTokens,
  jsonArrayElements,
  jsonBytes,
  localDate,
  measureSourceSpans,
  pathParameterNames,
  pruneForDrop,
  summarizeTranscript,
} from './agent-cost.mjs';

const benchDir = dirname(fileURLToPath(import.meta.url));

test('token approximation is ceil(bytes / 4) and documented', () => {
  assert.equal(approxTokens(0), 0);
  assert.equal(approxTokens(1), 1);
  assert.equal(approxTokens(4), 1);
  assert.equal(approxTokens(5), 2);
  assert.equal(approxTokens(4_000), 1_000);
  assert.equal(approxTokens(4_001), 1_001);
});

test('source spans count distinct multi-line citations once', () => {
  const payload = {
    declaration_span: { file: 'a.rs', start_line: 10, end_line: 10, snippet: 'struct A;' },
    property_spans: {
      one: { file: 'a.rs', start_line: 11, end_line: 13, snippet: 'one' },
      // The same span repeated through the schema index must not count twice.
      two: { file: 'a.rs', start_line: 11, end_line: 13, snippet: 'one' },
    },
    schema_index: [
      { citation: { file: 'b.rs', start_line: 1, end_line: 2, snippet: 'xx' } },
    ],
    unrelated: { file: 'a.rs', note: 'not a span' },
  };
  assert.deepEqual(measureSourceSpans(payload), { spans: 3, lines: 1 + 3 + 2, bytes: 9 + 3 + 2 });
});

test('json array elements are sliced exactly from the raw response', () => {
  const raw = '{\n  "claim_id": "c1",\n  "tasks": [\n    {"task_id": "a", "n": 1},\n    {"task_id": "b", "nested": [1, {"x": "]"}]}\n  ],\n  "lease": 1\n}';
  const slices = jsonArrayElements(raw);
  assert.equal(slices.length, 2);
  assert.deepEqual(JSON.parse(slices[0].text), { task_id: 'a', n: 1 });
  assert.deepEqual(JSON.parse(slices[1].text), { task_id: 'b', nested: [1, { x: ']' }] });
  assert.equal(slices[0].bytes, Buffer.byteLength(slices[0].text));
  assert.equal(slices[1].bytes, Buffer.byteLength('{"task_id": "b", "nested": [1, {"x": "]"}]}'));
  // The envelope is everything that is not a task object.
  const taskBytes = slices.reduce((sum, slice) => sum + slice.bytes, 0);
  assert.equal(Buffer.byteLength(raw) - taskBytes, 65);
});

test('json array element bytes are UTF-8, not UTF-16 code units', () => {
  const raw = '{"tasks": [{"text": "héllo → 世界"}]}';
  const [slice] = jsonArrayElements(raw);
  assert.equal(slice.bytes, Buffer.byteLength(slice.text, 'utf8'));
  // Non-ASCII text: the two lengths differ, so a code-unit count would fail.
  assert.notEqual(slice.bytes, slice.text.length);
});

function schemaRecord(overrides = {}) {
  return {
    taskId: 'schema:Item',
    kind: 'schema',
    targetKey: 'Item',
    claimId: 'c1',
    payloadBytes: 400,
    compactPayloadBytes: 300,
    sourceSpans: 2,
    sourceLines: 10,
    sourceBytes: 200,
    fragmentBytes: 80,
    submittedFragmentBytes: 80,
    inputBytes: 480,
    outputBytes: 80,
    submissions: 1,
    retries: 0,
    proposed: 4,
    kept: 4,
    dropped: 0,
    retryInputBytes: 0,
    retryOutputBytes: 0,
    wallMs: 5,
    status: 'done',
    ...overrides,
  };
}

function retriedRouteRecord() {
  // Two submissions: payload 1000 + fragment 200, then payload 1000 + fragment 150.
  return {
    taskId: 'route:GET /items/{id}',
    kind: 'route',
    targetKey: 'GET /items/{id}',
    claimId: 'c2',
    payloadBytes: 1000,
    compactPayloadBytes: 900,
    sourceSpans: 3,
    sourceLines: 40,
    sourceBytes: 800,
    fragmentBytes: 150,
    submittedFragmentBytes: 350,
    inputBytes: 2350,
    outputBytes: 350,
    submissions: 2,
    retries: 1,
    proposed: 6,
    kept: 5,
    dropped: 1,
    retryInputBytes: 1200,
    retryOutputBytes: 200,
    wallMs: 9,
    status: 'done',
  };
}

test('aggregation sums records and groups by task kind', () => {
  const { totals, byKind } = aggregateRecords([schemaRecord(), retriedRouteRecord()]);
  assert.equal(totals.claims, 2);
  assert.equal(totals.payloadBytes, 1400);
  assert.equal(totals.compactPayloadBytes, 1200);
  assert.equal(totals.payloadTokens, 350); // 100 + 250
  assert.equal(totals.sourceLines, 50);
  assert.equal(totals.inputBytes, 2830);
  assert.equal(totals.inputTokens, 708); // ceil(480/4) + ceil(2350/4)
  assert.equal(totals.outputBytes, 430);
  assert.equal(totals.outputTokens, 108); // 20 + 88
  assert.equal(totals.submissions, 3);
  assert.equal(totals.retries, 1);
  assert.equal(totals.proposed, 10);
  assert.equal(totals.kept, 9);
  assert.equal(totals.dropped, 1);
  assert.equal(totals.unresolved, 0);

  assert.equal(totals.avgPayloadBytes, 700);
  assert.equal(totals.payloadBytesPerSourceLine, 28);
  assert.equal(totals.payloadBytesPerSourceByte, 1.4);
  assert.equal(totals.avgSubmissions, 1.5);
  assert.equal(totals.dropRate, 0.1);
  assert.equal(totals.outputTokensPerKeptElement, 12);
  assert.equal(totals.payloadTokensPerKeptElement, 38.8889);

  assert.deepEqual(Object.keys(byKind), ['route', 'schema']);
  assert.equal(byKind.schema.claims, 1);
  assert.equal(byKind.route.claims, 1);
  assert.equal(byKind.route.payloadBytes, 1000);
  assert.equal(byKind.route.avgSubmissions, 2);
});

test('retry overhead is the cost of superseded attempts', () => {
  const { totals } = aggregateRecords([retriedRouteRecord()]);
  // Superseded attempts: every submission except the last one. The first
  // attempt re-sent its payload and fragment; only its fragment is output.
  assert.equal(totals.retryInputBytes, 1200); // the payload and fragment re-sent
  assert.equal(totals.retryOutputBytes, 200); // the superseded fragment
  assert.equal(totals.retryInputTokens, 300);
  assert.equal(totals.retryOutputTokens, 50);
  // Without a retry there is no overhead.
  const clean = aggregateRecords([schemaRecord()]).totals;
  assert.equal(clean.retryInputBytes, 0);
  assert.equal(clean.retryOutputBytes, 0);
});

test('unresolved records are counted and do not become kept elements', () => {
  const { totals } = aggregateRecords([
    schemaRecord({ status: 'unresolved', kept: 0, dropped: 2, proposed: 2 }),
  ]);
  assert.equal(totals.unresolved, 1);
  assert.equal(totals.kept, 0);
  assert.equal(totals.outputTokensPerKeptElement, null);
});

test('aggregation is deterministic', () => {
  const records = [schemaRecord(), retriedRouteRecord()];
  const first = aggregateRecords(records);
  const second = aggregateRecords(structuredClone(records));
  assert.deepEqual(first, second);
  assert.equal(JSON.stringify(first), JSON.stringify(second));
});

test('drop pointers are pruned from the draft they name', () => {
  const schema = { kind: 'schema', properties: { id: {}, name: {} } };
  assert.equal(pruneForDrop(schema, '/components/schemas/Item/properties/id'), true);
  assert.deepEqual(Object.keys(schema.properties), ['name']);
  assert.equal(pruneForDrop(schema, '/components/schemas/Item'), false);

  const route = {
    kind: 'route',
    responses: { 200: {}, 404: {} },
    parameters: [{ name: 'id' }],
    request_body: { schema_ref: 'Item' },
    security: { name: 'bearerAuth' },
  };
  assert.equal(pruneForDrop(route, '/paths/GET ~1items~1{id}/responses/200'), true);
  assert.deepEqual(Object.keys(route.responses), ['404']);
  assert.equal(pruneForDrop(route, '/paths/GET ~1items~1{id}/parameters/0'), true);
  assert.equal(route.parameters.length, 0);
  assert.equal(pruneForDrop(route, '/paths/GET ~1items~1{id}/requestBody/content'), true);
  assert.equal(route.request_body, undefined);
  assert.equal(pruneForDrop(route, '/paths/GET ~1items~1{id}/security/0'), true);
  assert.equal(route.security, undefined);
});

test('json byte length is the UTF-8 length of the compact form', () => {
  assert.equal(jsonBytes({ a: 1 }), Buffer.byteLength('{"a":1}'));
  assert.equal(jsonBytes({ text: 'héllo' }), Buffer.byteLength('{"text":"héllo"}'));
});

test('the run date is the local calendar date', () => {
  // Constructed from local components, so the result is timezone-independent.
  assert.equal(localDate(new Date(2026, 11, 20, 4, 30)), '2026-12-20');
  assert.equal(localDate(new Date(2027, 0, 1, 0, 0)), '2027-01-01');
});

test('path parameter names cover braces, regex constraints, and Express colons', () => {
  assert.deepEqual(pathParameterNames('/items/{id}'), ['id']);
  assert.deepEqual(pathParameterNames('/items/{id:\\d+}'), ['id']);
  assert.deepEqual(pathParameterNames('/users/:userId/posts/:postId'), ['userId', 'postId']);
  assert.deepEqual(pathParameterNames('/:id/{id}'), ['id']);
});

test('checked-in transcripts re-aggregate to their recorded metrics', () => {
  const dataDir = join(benchDir, 'data');
  const names = readdirSync(dataDir).filter((name) => name.endsWith('.json'));
  assert.ok(names.length >= 2, 'at least two benchmark transcripts are checked in');
  for (const name of names) {
    const transcript = JSON.parse(readFileSync(join(dataDir, name), 'utf8'));
    const again = summarizeTranscript(structuredClone(transcript));
    assert.deepEqual(again.metrics, transcript.metrics, name);
    assert.equal(transcript.meta.tokenApproximation, 'tokens = ceil(utf8_bytes / 4)', name);
  }
});
