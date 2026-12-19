#!/usr/bin/env node
// Agent cost and extraction efficiency (issue #120).
//
// Drives a scripted drafter over one Nasca workspace through the real CLI
// (`init -> discover -> next -> draft -> submit -> assemble -> report`) and
// records what the agent loop cost:
//
//   - claim payloads: bytes per task, approximated tokens, cited source lines
//     and bytes, split by task kind;
//   - drafts: submitted fragment bytes, approximated output tokens;
//   - round-trips: `next` batches, `submit` calls, retries after drops, kept
//     and dropped elements;
//   - requeues and assembly output from the final report.
//
// Token counts are approximations and are labelled as such everywhere:
// `tokens = ceil(bytes / 4)` over the exact UTF-8 byte length of the JSON the
// CLI delivers (claim payloads, pretty-printed, sliced verbatim from `next`) or
// receives (submitted fragments, compact). No model runs here: the drafter is
// the deterministic scripted heuristic in this file, so `model` is `null`.
//
// Usage:
//   node scripts/bench/agent-cost.mjs --repo .scratch/agent-cost/fastapi \
//     --nasca ./target/debug/nasca --out scripts/bench/data/agent-cost-fastapi.json
//
// The JSON transcript written with `--out` is the checked-in record behind
// docs/benchmarks/agent-cost.mdx; `--from-transcript` re-aggregates one without
// touching a workspace.

import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, isAbsolute, join, relative, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

/** Bytes per approximated token. Deliberately a fixed, documented ratio. */
export const BYTES_PER_TOKEN = 4;

/** Approximate a token count from a UTF-8 byte count (`ceil(bytes / 4)`). */
export function approxTokens(bytes) {
  return Math.ceil(bytes / BYTES_PER_TOKEN);
}

/** Exact UTF-8 byte length of a compact JSON serialization. */
export function jsonBytes(value) {
  return Buffer.byteLength(JSON.stringify(value), 'utf8');
}

/**
 * Cited source lines and bytes in one claim payload.
 *
 * Every `{file, start_line, end_line, snippet}` object anywhere in the payload
 * counts once per distinct span; lines are `end_line - start_line + 1` and
 * bytes are the snippet's UTF-8 length. Nested citations (schema index
 * entries, property citations) count too: they are part of what the agent
 * reads.
 */
export function measureSourceSpans(value) {
  const seen = new Set();
  let lines = 0;
  let bytes = 0;
  let spans = 0;
  const walk = (node) => {
    if (Array.isArray(node)) {
      for (const child of node) walk(child);
      return;
    }
    if (!node || typeof node !== 'object') return;
    if (
      typeof node.file === 'string' &&
      Number.isInteger(node.start_line) &&
      Number.isInteger(node.end_line)
    ) {
      const key = `${node.file}:${node.start_line}-${node.end_line}`;
      if (!seen.has(key)) {
        seen.add(key);
        spans += 1;
        lines += Math.max(0, node.end_line - node.start_line + 1);
        bytes += Buffer.byteLength(String(node.snippet ?? ''), 'utf8');
      }
      return;
    }
    for (const child of Object.values(node)) walk(child);
  };
  walk(value);
  return { spans, lines, bytes };
}

/** One empty accumulator. Every metric is additive across records. */
function emptyTotals() {
  return {
    claims: 0,
    payloadBytes: 0,
    compactPayloadBytes: 0,
    payloadTokens: 0,
    sourceLines: 0,
    sourceBytes: 0,
    sourceSpans: 0,
    fragmentBytes: 0,
    inputBytes: 0,
    inputTokens: 0,
    outputBytes: 0,
    outputTokens: 0,
    submissions: 0,
    retries: 0,
    proposed: 0,
    kept: 0,
    dropped: 0,
    unresolved: 0,
    retryInputBytes: 0,
    retryOutputBytes: 0,
    wallMs: 0,
  };
}

function addInto(totals, record) {
  totals.claims += 1;
  totals.payloadBytes += record.payloadBytes;
  totals.compactPayloadBytes += record.compactPayloadBytes ?? record.payloadBytes;
  totals.payloadTokens += approxTokens(record.payloadBytes);
  totals.sourceLines += record.sourceLines;
  totals.sourceBytes += record.sourceBytes;
  totals.sourceSpans += record.sourceSpans;
  totals.fragmentBytes += record.fragmentBytes;
  totals.inputBytes += record.inputBytes;
  totals.inputTokens += approxTokens(record.inputBytes);
  totals.outputBytes += record.outputBytes;
  totals.outputTokens += approxTokens(record.outputBytes);
  totals.submissions += record.submissions;
  totals.retries += record.retries;
  totals.proposed += record.proposed;
  totals.kept += record.kept;
  totals.dropped += record.dropped;
  totals.unresolved += record.status === 'done' ? 0 : 1;
  totals.retryInputBytes += record.retryInputBytes;
  totals.retryOutputBytes += record.retryOutputBytes;
  totals.wallMs += record.wallMs;
}

function ratio(numerator, denominator) {
  return denominator === 0 ? null : Number((numerator / denominator).toFixed(4));
}

/** Derived (non-additive) metrics for one accumulator. */
function derive(totals) {
  return {
    ...totals,
    avgPayloadBytes: ratio(totals.payloadBytes, totals.claims),
    avgPayloadTokens: ratio(totals.payloadTokens, totals.claims),
    avgSourceLines: ratio(totals.sourceLines, totals.claims),
    payloadBytesPerSourceLine: ratio(totals.payloadBytes, totals.sourceLines),
    payloadBytesPerSourceByte: ratio(totals.payloadBytes, totals.sourceBytes),
    avgSubmissions: ratio(totals.submissions, totals.claims),
    avgInputTokens: ratio(totals.inputTokens, totals.claims),
    avgOutputTokens: ratio(totals.outputTokens, totals.claims),
    payloadTokensPerKeptElement: ratio(totals.payloadTokens, totals.kept),
    outputTokensPerKeptElement: ratio(totals.outputTokens, totals.kept),
    inputTokensPerKeptElement: ratio(totals.inputTokens, totals.kept),
    dropRate: ratio(totals.dropped, totals.proposed),
    retryInputTokens: approxTokens(totals.retryInputBytes),
    retryOutputTokens: approxTokens(totals.retryOutputBytes),
  };
}

/**
 * Aggregate per-task records into totals, per-kind groups, and efficiency
 * ratios. Pure and deterministic: the same records always produce the same
 * object (no timestamps, no clock).
 */
export function aggregateRecords(records) {
  const totals = emptyTotals();
  const byKind = {};
  for (const record of records) {
    addInto(totals, record);
    const kind = record.kind;
    byKind[kind] ??= emptyTotals();
    addInto(byKind[kind], record);
  }
  const kinds = Object.fromEntries(
    Object.keys(byKind)
      .sort()
      .map((kind) => [kind, derive(byKind[kind])]),
  );
  return { totals: derive(totals), byKind: kinds };
}

/** Format a count with thousands separators. */
export function group(value) {
  return String(value).replace(/\B(?=(\d{3})+(?!\d))/g, ',');
}

/** Human-readable lines for one run summary. */
export function renderSummary(summary) {
  const { totals, byKind } = summary.metrics;
  const lines = [
    `repo: ${summary.meta.repo}`,
    `target: ${summary.meta.target.repo ?? 'unknown'} @ ${summary.meta.target.commit || 'no commit'}`,
    `nasca ${summary.meta.nasca.version} · agent ${summary.meta.agent.name} (model: none)`,
    `claims: ${group(totals.claims)} · submissions: ${group(totals.submissions)} · retries: ${group(totals.retries)} · drops: ${group(totals.dropped)}`,
    `payload: ${group(totals.payloadBytes)} B (~${group(totals.payloadTokens)} tok) over ${group(totals.sourceLines)} cited source lines`,
    `input: ${group(totals.inputBytes)} B (~${group(totals.inputTokens)} tok) · output: ${group(totals.outputBytes)} B (~${group(totals.outputTokens)} tok)`,
    `output tokens per kept element: ${totals.outputTokensPerKeptElement} · retry overhead: ~${group(totals.retryInputTokens + totals.retryOutputTokens)} tok`,
    summary.meta?.elapsedMs
      ? `wall time: ${(summary.meta.elapsedMs / 1000).toFixed(2)} s elapsed`
      : `submit wall time: ${(totals.wallMs / 1000).toFixed(2)} s`,
  ];
  for (const [kind, metrics] of Object.entries(byKind)) {
    lines.push(
      `  ${kind}: ${group(metrics.claims)} claims · avg payload ${group(Math.round(metrics.avgPayloadBytes))} B · ${metrics.payloadBytesPerSourceLine} B/line · ${metrics.avgSubmissions} submissions/claim`,
    );
  }
  return `${lines.join('\n')}\n`;
}

// ---------------------------------------------------------------------------
// Scripted drafter
//
// The rules only read the claim payload and the source files its spans cite:
// schema drafts from declaration/property spans plus typed metadata, route
// drafts from the route/handler spans, path parameters found in the handler
// body, the first status line (or implicit-OK marker), a request body when a
// handler line names a schema from the verified index, and security when the
// claim says auth is required and a cited line anchors it.
// ---------------------------------------------------------------------------

const LANGUAGE_BY_EXTENSION = {
  '.py': 'python',
  '.go': 'go',
  '.js': 'express',
  '.jsx': 'express',
  '.ts': 'express',
  '.tsx': 'express',
  '.mjs': 'express',
  '.cjs': 'express',
  '.rs': 'rust',
};

const GO_STATUS = {
  StatusOK: 200, StatusCreated: 201, StatusAccepted: 202, StatusNoContent: 204,
  StatusMovedPermanently: 301, StatusFound: 302, StatusNotModified: 304,
  StatusBadRequest: 400, StatusUnauthorized: 401, StatusForbidden: 403,
  StatusNotFound: 404, StatusMethodNotAllowed: 405, StatusConflict: 409,
  StatusGone: 410, StatusUnprocessableEntity: 422, StatusTooManyRequests: 429,
  StatusInternalServerError: 500, StatusNotImplemented: 501,
  StatusBadGateway: 502, StatusServiceUnavailable: 503,
};

const RUST_STATUS = {
  OK: 200, CREATED: 201, ACCEPTED: 202, NO_CONTENT: 204,
  BAD_REQUEST: 400, UNAUTHORIZED: 401, FORBIDDEN: 403, NOT_FOUND: 404,
  CONFLICT: 409, UNPROCESSABLE_ENTITY: 422, TOO_MANY_REQUESTS: 429,
  INTERNAL_SERVER_ERROR: 500,
};

const STATUS_RULES = {
  python: [
    { re: /status_code\s*=\s*(\d{3})\b/ },
    { re: /status\.HTTP_(\d{3})_/ },
    { re: /HTTP_(\d{3})_[A-Z_]+/ },
  ],
  go: [
    { re: /WriteHeader\((\d{3})\)/ },
    { re: /http\.(Status[A-Za-z]+)/, map: GO_STATUS },
  ],
  express: [{ re: /\.status\((\d{3})\)/ }, { re: /sendStatus\((\d{3})\)/ }],
  rust: [
    { re: /StatusCode::from_u16\((\d{3})\)/ },
    { re: /StatusCode::([A-Z_]+)/, map: RUST_STATUS },
  ],
  generic: [],
};

const IMPLICIT_OK = {
  python: ['JSONResponse(', 'ORJSONResponse(', 'PlainTextResponse(', 'Response(', 'return '],
  go: ['w.Write(', 'json.NewEncoder(', 'json.Marshal(', 'io.WriteString(w,', 'fmt.Fprint(w,', 'render.Render(', 'render.JSON(', 'render.Respond(', 'render.RenderList(', 'pprof.Handler(', 'pprof.Index', 'pprof.Profile', 'pprof.Symbol', 'pprof.Cmdline', 'pprof.Trace', 'expvar.Handler('],
  express: ['res.json(', 'res.send(', 'res.end('],
  rust: ['Json(', 'Html(', 'into_response(', 'IntoResponse'],
  generic: [],
};

const REQUEST_MARKERS = {
  python: /:\s*[A-Za-z_]/,
  go: /\b(Decode|Unmarshal|Bind|BindJSON|ShouldBindJSON)\s*\(/,
  express: /req\.body|body\b/,
  rust: /Json</,
  generic: /./,
};

const AUTH_MARKERS = {
  python: ['current_user', 'get_current_user', 'get_current_active_user', 'oauth2', 'HTTPBearer', 'OAuth2PasswordBearer', 'Security('],
  go: ['AuthMiddleware', 'authMiddleware', 'RequireAuth', 'requireAuth', 'ValidateToken', 'ParseToken', 'BearerToken', 'jwtMiddleware', 'Authorization', 'Bearer'],
  express: ['req.user', 'authMiddleware', 'requireAuth', 'authenticate', 'passport', 'jwt', 'token'],
  rust: ['auth', 'Auth', 'bearer', 'Bearer', 'middleware::from_fn', 'requires_auth'],
  generic: ['auth', 'Auth', 'token'],
};

const TYPE_RULES = [
  [/\b(uuid\.UUID|str|EmailStr|SecretStr|datetime|date|time|string|time\.Time|net\.IP)\b/, 'string'],
  [/\b(int|int8|int16|int32|int64|uint|uint8|uint16|uint32|uint64|byte|rune|integer)\b/, 'integer'],
  [/\b(float32|float64|float|Decimal|number)\b/, 'number'],
  [/\b(bool|boolean)\b/, 'boolean'],
  [/\[\]|\b(list|List|Sequence|array)\b/, 'array'],
  [/\b(dict|Dict|map\[|object)\b/, 'object'],
];

function languageOf(file) {
  const dot = file.lastIndexOf('.');
  return LANGUAGE_BY_EXTENSION[file.slice(dot)] ?? 'generic';
}

function mapType(text) {
  for (const [pattern, type] of TYPE_RULES) {
    if (pattern.test(text)) return type;
  }
  return 'string';
}

function citation(span) {
  return {
    file: span.file,
    start_line: span.start_line,
    end_line: span.end_line,
    snippet: span.snippet,
  };
}

function lineCitation(file, number, text) {
  return { file, start_line: number, end_line: number, snippet: text.replace(/\r$/, '') };
}

/**
 * Parameter names in a route template: `{id}`, `{id:regex}` and Express-style
 * `:id`, deduplicated in template order.
 */
export function pathParameterNames(path) {
  const names = [];
  for (const match of path.matchAll(/\{([^}:]+)(?::[^}]*)?\}/g)) names.push(match[1]);
  // Express `:name` segments; brace expressions are already consumed above, so
  // a constraint like `{id:uuid}` cannot contribute a second name.
  const withoutBraces = path.replace(/\{[^}]*\}/g, '');
  for (const match of withoutBraces.matchAll(/:([A-Za-z_][A-Za-z0-9_]*)/g)) {
    names.push(match[1]);
  }
  return [...new Set(names)];
}

/** Read a file's lines once per run. */
function makeReader(repo) {
  const cache = new Map();
  return (file) => {
    if (!cache.has(file)) {
      const path = join(repo, file);
      cache.set(
        file,
        existsSync(path)
          ? readFileSync(path, 'utf8').split(/\r?\n/)
          : [],
      );
    }
    return cache.get(file);
  };
}

/** Numbered lines from a span's start through its end plus `window` lines. */
function windowLines(read, span, window = 80) {
  const lines = read(span.file);
  const first = Math.max(1, span.start_line);
  const last = Math.min(lines.length, Math.max(span.end_line, span.start_line) + window);
  const out = [];
  for (let number = first; number <= last; number += 1) {
    out.push({ number, text: lines[number - 1] ?? '' });
  }
  return out;
}

/** Blank out string literals and line comments so braces can be counted. */
function maskCode(line) {
  return line
    .replace(/\/\/.*$/, '')
    .replace(/"(?:\\.|[^"\\])*"/g, '""')
    .replace(/'(?:\\.|[^'\\])*'/g, "''")
    .replace(/`[^`]*`/g, '``');
}

/**
 * Numbered lines of the handler body: indentation-delimited for Python, and
 * brace-matched (strings and line comments masked) for Go, JavaScript,
 * TypeScript and Rust. Falls back to the span plus a window when no body can
 * be delimited, so a malformed span still yields citable lines.
 */
function bodyLines(read, span) {
  const lines = read(span.file);
  const start = Math.max(1, span.start_line);
  const language = languageOf(span.file);
  const out = [];
  if (language === 'python') {
    const first = lines[start - 1] ?? '';
    const indent = first.length - first.trimStart().length;
    let inBody = false;
    for (let number = start; number <= lines.length && out.length < 400; number += 1) {
      const text = lines[number - 1] ?? '';
      const stripped = text.trim();
      const current = text.length - text.trimStart().length;
      if (!inBody) {
        out.push({ number, text });
        // The signature may span lines; the body starts after its closing
        // colon at the declaration's indentation.
        if (stripped.endsWith(':') && current <= indent) inBody = true;
        continue;
      }
      if (stripped !== '' && current <= indent && !/^[)\]}]/.test(stripped)) break;
      out.push({ number, text });
    }
  } else {
    let depth = 0;
    let seen = false;
    for (let number = start; number <= lines.length && out.length < 400; number += 1) {
      const text = lines[number - 1] ?? '';
      out.push({ number, text });
      for (const char of maskCode(text)) {
        if (char === '{') {
          depth += 1;
          seen = true;
        } else if (char === '}') {
          depth -= 1;
        }
      }
      if (seen && depth <= 0) break;
    }
  }
  return out.length > 0 ? out : windowLines(read, span);
}

/** Exact byte slices of the objects in a JSON array under `key`. */
export function jsonArrayElements(raw, key = 'tasks') {
  const keyAt = raw.indexOf(`"${key}"`);
  if (keyAt < 0) return [];
  let index = raw.indexOf('[', keyAt);
  if (index < 0) return [];
  const slices = [];
  let depth = 0;
  let start = -1;
  let inString = false;
  let escaped = false;
  for (; index < raw.length; index += 1) {
    const char = raw[index];
    if (inString) {
      if (escaped) escaped = false;
      else if (char === '\\') escaped = true;
      else if (char === '"') inString = false;
      continue;
    }
    if (char === '"') {
      inString = true;
      continue;
    }
    if (char === '{') {
      depth += 1;
      if (depth === 1) start = index;
    } else if (char === '}') {
      depth -= 1;
      if (depth === 0 && start >= 0) {
        const text = raw.slice(start, index + 1);
        slices.push({ text, bytes: Buffer.byteLength(text, 'utf8') });
        start = -1;
      }
    } else if (char === ']' && depth === 0) {
      break;
    }
  }
  return slices;
}

function findLine(lines, predicate) {
  for (const line of lines) {
    if (predicate(line.text)) return line;
  }
  return null;
}

/** Whether a line is a comment in `language` (comments never anchor). */
function isComment(text, language) {
  const stripped = text.trimStart();
  if (language === 'python') return stripped.startsWith('#');
  return (
    stripped.startsWith('//') ||
    stripped.startsWith('/*') ||
    stripped.startsWith('* ') ||
    stripped.startsWith('*') ||
    stripped.startsWith('#')
  );
}

/** First non-comment line matching `predicate`. */
function findCodeLine(lines, language, predicate) {
  return findLine(lines, (text) => !isComment(text, language) && predicate(text));
}

function findStatus(lines, language) {
  for (const line of lines) {
    if (isComment(line.text, language)) continue;
    for (const rule of STATUS_RULES[language] ?? []) {
      const match = rule.re.exec(line.text);
      if (!match) continue;
      const code = rule.map ? rule.map[match[1]] : Number(match[1]);
      if (code) return { code, ...line };
    }
  }
  return null;
}

function findImplicitOk(lines, language) {
  const markers = IMPLICIT_OK[language] ?? [];
  for (const line of lines) {
    if (isComment(line.text, language)) continue;
    const marker = markers.find((candidate) => line.text.includes(candidate));
    if (marker) return { marker, ...line };
  }
  return null;
}

function draftSchema(claim) {
  const spans = claim.source_spans ?? {};
  const declaration = spans.declaration_span;
  if (!declaration) return null;
  const properties = {};
  for (const [wire, span] of Object.entries(spans.property_spans ?? {})) {
    const meta = (spans.property_metadata ?? {})[wire] ?? {};
    const type = meta.schema_type ?? 'string';
    let items = null;
    if (type === 'array' && meta.item_type) {
      items = {
        nullable: false,
        schema_type: meta.item_type,
        required: true,
        citation: citation(span),
        properties: {},
        items: null,
      };
    }
    properties[wire] = {
      nullable: Boolean(meta.nullable),
      schema_type: type,
      required: Boolean(meta.required),
      citation: citation(span),
      properties: {},
      items,
    };
  }
  return {
    kind: 'schema',
    task_id: claim.task_id,
    name: claim.target_key,
    source_kind: claim.source_kind ?? 'deterministic_static',
    citation: citation(declaration),
    properties,
  };
}

function draftRoute(claim, read) {
  const spans = claim.source_spans ?? {};
  const routeSpan = spans.route_span ?? spans.handler_span;
  const handlerSpan = spans.handler_span ?? routeSpan;
  if (!routeSpan || !handlerSpan) return null;
  const [method, ...rest] = claim.target_key.split(' ');
  const path = rest.join(' ');
  const language = languageOf(handlerSpan.file);
  const routeLines = windowLines(read, routeSpan, 4);
  const handlerLines = bodyLines(read, handlerSpan);
  const schemaNames = (claim.schema_index ?? []).map((entry) => entry.name);
  const fragment = {
    kind: 'route',
    task_id: claim.task_id,
    method,
    path,
    transport: claim.transport ?? 'http',
    operation_citation: citation(routeSpan),
    handler_citation: citation(handlerSpan),
    parameters: [],
    responses: {},
  };

  for (const name of pathParameterNames(path)) {
    const pattern = new RegExp(`\\b${name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\b`);
    // Prefer a line where the name is code, not a string literal (the route
    // template itself is a string); Go accessors like URLParam(r, "id") still
    // anchor through the gate's documented lookup exception, so fall back.
    const found =
      findCodeLine(handlerLines, language, (text) => pattern.test(maskCode(text))) ??
      findCodeLine(handlerLines, language, (text) => pattern.test(text)) ??
      findCodeLine(routeLines, language, (text) => pattern.test(maskCode(text))) ??
      findCodeLine(routeLines, language, (text) => pattern.test(text));
    if (!found) continue;
    fragment.parameters.push({
      name,
      in: 'path',
      required: true,
      schema_type: mapType(found.text),
      citation: lineCitation(handlerSpan.file, found.number, found.text),
    });
  }

  if (schemaNames.length > 0) {
    const marker = REQUEST_MARKERS[language] ?? REQUEST_MARKERS.generic;
    const found = findCodeLine(handlerLines, language, (text) => {
      if (!marker.test(text)) return false;
      return schemaNames.some((name) => new RegExp(`\\b${name}\\b`).test(text));
    });
    if (found) {
      const schema = schemaNames.find((name) => new RegExp(`\\b${name}\\b`).test(found.text));
      fragment.request_body = {
        content_type: 'application/json',
        schema_ref: schema,
        citation: lineCitation(handlerSpan.file, found.number, found.text),
      };
    }
  }

  const explicit =
    findStatus(routeLines, language) ?? findStatus(handlerLines, language);
  if (explicit) {
    const response = {
      citation: lineCitation(handlerSpan.file, explicit.number, explicit.text),
    };
    const schema = schemaNames.find((name) => new RegExp(`\\b${name}\\b`).test(explicit.text));
    if (schema) {
      response.content_type = 'application/json';
      response.schema_ref = schema;
    }
    fragment.responses[String(explicit.code)] = response;
  } else {
    const implicit = findImplicitOk(handlerLines, language);
    const line = implicit ?? handlerLines[0];
    const response = {
      citation: lineCitation(handlerSpan.file, line.number, line.text),
    };
    const schema = schemaNames.find((name) => new RegExp(`\\b${name}\\b`).test(line.text));
    if (schema) {
      response.content_type = 'application/json';
      response.schema_ref = schema;
    }
    fragment.responses['200'] = response;
  }

  if ((claim.security ?? {}).requires_auth) {
    const markers = AUTH_MARKERS[language] ?? AUTH_MARKERS.generic;
    const found =
      findCodeLine(handlerLines, language, (text) => markers.some((marker) => text.includes(marker))) ??
      findCodeLine(routeLines, language, (text) => markers.some((marker) => text.includes(marker)));
    if (found) {
      fragment.security = {
        scheme: 'bearer',
        name: 'bearerAuth',
        citation: lineCitation(handlerSpan.file, found.number, found.text),
      };
    }
  }
  return fragment;
}

/** Draft one fragment for one claimed task, or `null` when impossible. */
export function draftFragment(claim, read) {
  if (claim.kind === 'schema') return draftSchema(claim);
  if (claim.kind === 'route') return draftRoute(claim, read);
  return null;
}

/**
 * Remove the element a drop pointer names from a draft, for retry-after-drop.
 *
 * Drop pointers are canonical OpenAPI/evidence pointers (`/components/
 * schemas/Item/properties/id`, `/paths/GET ~1items~1{id}/responses/200`), not
 * pointers into the fragment JSON, so they are mapped back by element shape:
 * a schema property, a route response, a route parameter index, the request
 * body, or the security requirement. Returns false when the pointer names
 * something that cannot be pruned (the whole schema or operation).
 */
export function pruneForDrop(fragment, pointer) {
  const unescape = (token) => token.replaceAll('~1', '/').replaceAll('~0', '~');
  if (fragment.kind === 'schema') {
    const property = /\/properties\/([^/]+)$/.exec(pointer);
    if (property && fragment.properties) {
      const name = unescape(property[1]);
      if (name in fragment.properties) {
        delete fragment.properties[name];
        return true;
      }
    }
    return false;
  }
  if (fragment.kind !== 'route') return false;
  const response = /\/responses\/([^/]+)/.exec(pointer);
  if (response) {
    const code = unescape(response[1]);
    if (code in (fragment.responses ?? {})) {
      delete fragment.responses[code];
      return true;
    }
    return false;
  }
  const parameter = /\/parameters\/(\d+)/.exec(pointer);
  if (parameter && fragment.parameters) {
    const index = Number(parameter[1]);
    if (index < fragment.parameters.length) {
      fragment.parameters.splice(index, 1);
      return true;
    }
    return false;
  }
  if (/\/requestBody/.test(pointer) && fragment.request_body) {
    delete fragment.request_body;
    return true;
  }
  if (/\/security/.test(pointer) && fragment.security) {
    delete fragment.security;
    return true;
  }
  return false;
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

function nowMs() {
  return Number(process.hrtime.bigint()) / 1e6;
}

/** Local calendar date (`YYYY-MM-DD`); the run date recorded in the docs. */
export function localDate(now = new Date()) {
  const year = now.getFullYear();
  const month = String(now.getMonth() + 1).padStart(2, '0');
  const day = String(now.getDate()).padStart(2, '0');
  return `${year}-${month}-${day}`;
}

function parseArgs(argv) {
  const options = {
    nasca: 'nasca',
    repo: null,
    batch: 200,
    maxRetries: 3,
    out: null,
    title: null,
    target: null,
    assemble: true,
    force: false,
    init: true,
    json: false,
    fromTranscript: null,
    quiet: false,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    const value = () => {
      index += 1;
      if (index >= argv.length) throw new Error(`${arg} needs a value`);
      return argv[index];
    };
    switch (arg) {
      case '--nasca': options.nasca = value(); break;
      case '--repo': options.repo = value(); break;
      case '--batch': options.batch = Number(value()); break;
      case '--max-retries': options.maxRetries = Number(value()); break;
      case '--out': options.out = value(); break;
      case '--title': options.title = value(); break;
      case '--target': options.target = value(); break;
      case '--from-transcript': options.fromTranscript = value(); break;
      case '--no-assemble': options.assemble = false; break;
      case '--force': options.force = true; break;
      case '--no-init': options.init = false; break;
      case '--json': options.json = true; break;
      case '--quiet': options.quiet = true; break;
      case '--help':
      case '-h':
        process.stdout.write(
          'usage: node scripts/bench/agent-cost.mjs --repo <path> [--nasca <binary>] ' +
            '[--target <repo-name>] [--batch N] [--max-retries N] [--out file.json] [--title T] ' +
            '[--force] [--no-assemble] [--no-init] [--json] [--quiet]\n' +
            '       node scripts/bench/agent-cost.mjs --from-transcript file.json\n',
        );
        process.exit(0);
        break;
      default:
        throw new Error(`unknown argument ${arg}`);
    }
  }
  return options;
}

function createRunner(binary, repo) {
  const calls = { init: 0, discover: 0, next: 0, submit: 0, assemble: 0, verify: 0, report: 0 };
  const wallMs = { init: 0, discover: 0, next: 0, submit: 0, assemble: 0, verify: 0, report: 0 };
  const run = (args, input = undefined) => {
    const started = nowMs();
    const stdout = execFileSync(binary, ['--repo', repo, '--json', ...args], {
      input,
      encoding: 'utf8',
      maxBuffer: 512 * 1024 * 1024,
    });
    return { stdout, bytes: Buffer.byteLength(stdout, 'utf8'), wallMs: nowMs() - started };
  };
  const json = (args, input = undefined) => {
    const result = run(args, input);
    return { ...result, value: stdoutJson(result.stdout) };
  };
  return { calls, wallMs, run, json };
}

function stdoutJson(stdout) {
  const text = stdout.trim();
  if (text === '') return {};
  return JSON.parse(text);
}

function readVersion(binary) {
  return execFileSync(binary, ['--version'], { encoding: 'utf8' }).trim().replace(/^nasca\s+/, '');
}

/** Content hash of this script: the agent's version is the code that ran. */
function scriptVersion() {
  const bytes = readFileSync(fileURLToPath(import.meta.url));
  return `sha256:${createHash('sha256').update(bytes).digest('hex').slice(0, 12)}`;
}

function draftAndSubmit({ runner, claim, claimId, read, maxRetries, record }) {
  const fragment = draftFragment(claim, read);
  if (!fragment) {
    record.status = 'undraftable';
    return record;
  }
  let attempt = 0;
  for (;;) {
    const fragmentBytes = jsonBytes(fragment);
    const started = nowMs();
    let result;
    let error = null;
    try {
      result = runner.json(['submit', '-', '--claim-id', claimId], JSON.stringify(fragment));
    } catch (caught) {
      error = caught;
    }
    const submitMs = nowMs() - started;
    record.wallMs += submitMs;
    runner.wallMs.submit += submitMs;
    runner.calls.submit += 1;
    record.submissions += 1;
    record.submittedFragmentBytes += fragmentBytes;
    record.inputBytes += record.payloadBytes + fragmentBytes;
    record.outputBytes += fragmentBytes;
    record.finalFragmentBytes = fragmentBytes;
    if (error) {
      record.errors.push(String(error.message ?? error));
      record.status = 'error';
      return record;
    }
    const value = result.value;
    record.proposed += value.proposed ?? 0;
    record.dropped += value.dropped ?? 0;
    // The stored fragment is the last submission's (upsert by task id), so
    // `kept` is the final count while proposed/dropped stay cumulative.
    record.kept = value.kept ?? 0;
    for (const drop of value.drops ?? []) {
      record.drops.push({
        pointer: drop.pointer,
        elementKind: drop.element_kind,
        reason: drop.drop_reason,
      });
    }
    if ((value.dropped ?? 0) === 0) {
      record.status = 'done';
      return record;
    }
    if (attempt >= maxRetries) {
      record.status = 'unresolved';
      return record;
    }
    attempt += 1;
    let pruned = 0;
    for (const drop of value.drops ?? []) {
      if (pruneForDrop(fragment, drop.pointer)) pruned += 1;
    }
    if (pruned === 0) {
      record.status = 'unresolved';
      return record;
    }
    if (fragment.kind === 'route' && Object.keys(fragment.responses ?? {}).length === 0) {
      record.status = 'unresolved';
      return record;
    }
    record.retries += 1;
  }
}

function measureTask({ task, deliveredBytes, runner, read, maxRetries }) {
  const compactPayloadBytes = jsonBytes(task);
  const payloadBytes = deliveredBytes ?? compactPayloadBytes;
  const spans = measureSourceSpans(task);
  const record = {
    taskId: task.task_id,
    kind: task.kind,
    targetKey: task.target_key,
    claimId: task.claim_id,
    payloadBytes,
    compactPayloadBytes,
    sourceSpans: spans.spans,
    sourceLines: spans.lines,
    sourceBytes: spans.bytes,
    fragmentBytes: 0,
    finalFragmentBytes: 0,
    submittedFragmentBytes: 0,
    inputBytes: 0,
    outputBytes: 0,
    submissions: 0,
    retries: 0,
    proposed: 0,
    kept: 0,
    dropped: 0,
    drops: [],
    status: 'pending',
    errors: [],
    wallMs: 0,
  };
  return draftAndSubmit({
    runner,
    claim: task,
    claimId: task.claim_id,
    read,
    maxRetries,
    record,
  });
}

function finishRecord(record) {
  record.fragmentBytes = record.finalFragmentBytes;
  // Superseded attempts: every submission except the last one. Each cost its
  // payload plus its fragment on input, and its fragment on output; the final
  // submission's payload and fragment are the baseline cost of the task.
  record.retryInputBytes =
    record.inputBytes - (record.payloadBytes + record.finalFragmentBytes);
  record.retryOutputBytes = record.outputBytes - record.finalFragmentBytes;
  delete record.finalFragmentBytes;
  return record;
}

function runWorkspace(options) {
  const startedAt = nowMs();
  const repo = isAbsolute(options.repo) ? options.repo : resolve(options.repo);
  // The transcript records the workspace path relative to the invocation
  // directory so it stays portable; paths outside it stay absolute.
  const relativeRepo = relative(process.cwd(), repo);
  const repoLabel =
    relativeRepo.startsWith('..') || isAbsolute(relativeRepo) ? repo : relativeRepo;
  const binary = options.nasca;
  const read = makeReader(repo);
  const runner = createRunner(binary, repo);
  const version = readVersion(binary);

  let meta = {};
  if (options.init) {
    const init = runner.json(['init']);
    meta = init.value;
    runner.calls.init += 1;
    runner.wallMs.init += init.wallMs;
    const discover = runner.json(['discover']);
    runner.calls.discover += 1;
    runner.wallMs.discover += discover.wallMs;
    meta.discovery = discover.value;
  }

  const records = [];
  const batches = [];
  for (const kind of ['schema', 'route']) {
    for (;;) {
      const batch = runner.json(['next', '--kind', kind, '--batch', String(options.batch)]);
      runner.calls.next += 1;
      runner.wallMs.next += batch.wallMs;
      const tasks = batch.value.tasks ?? [];
      if (tasks.length === 0) break;
      const slices = jsonArrayElements(batch.stdout);
      if (slices.length !== tasks.length) {
        throw new Error(
          `next returned ${tasks.length} tasks but ${slices.length} task slices`,
        );
      }
      batches.push({
        claimId: batch.value.claim_id,
        kind,
        tasks: tasks.length,
        responseBytes: batch.bytes,
        taskPayloadBytes: slices.reduce((sum, slice) => sum + slice.bytes, 0),
        wallMs: Number(batch.wallMs.toFixed(1)),
      });
      tasks.forEach((task, index) => {
        records.push(
          finishRecord(
            measureTask({
              task,
              deliveredBytes: slices[index]?.bytes,
              runner,
              read,
              maxRetries: options.maxRetries,
            }),
          ),
        );
      });
    }
  }

  let assembly = null;
  let verification = null;
  let report = null;
  const commandErrors = [];
  if (options.assemble) {
    try {
      const assemble = runner.json([
        'assemble',
        ...(options.title ? ['--title', options.title] : []),
        ...(options.force ? ['--force'] : []),
      ]);
      runner.calls.assemble += 1;
      runner.wallMs.assemble += assemble.wallMs;
      assembly = {
        paths: assemble.value.paths,
        routes: assemble.value.routes,
        operations: assemble.value.counts?.operations ?? null,
        schemas: assemble.value.schemas,
        evidenceElements: assemble.value.counts?.evidence_elements ?? null,
        pathFindings: (assemble.value.path_findings ?? []).length,
        pathRequeues: (assemble.value.path_requeue_task_ids ?? []).length,
        openapiBytes: Buffer.byteLength(assemble.value.yaml ?? '', 'utf8'),
        evidenceBytes: Buffer.byteLength(assemble.value.evidence_json ?? '', 'utf8'),
      };
    } catch (caught) {
      commandErrors.push({ command: 'assemble', message: String(caught.message ?? caught) });
    }
    try {
      const verify = runner.json(['verify']);
      runner.calls.verify += 1;
      runner.wallMs.verify += verify.wallMs;
      verification = {
        checked: verify.value.checked_elements,
        valid: verify.value.valid_elements,
        stale: (verify.value.stale ?? []).length,
        requeued: (verify.value.requeued_tasks ?? []).length,
      };
    } catch (caught) {
      commandErrors.push({ command: 'verify', message: String(caught.message ?? caught) });
    }
    try {
      const reportCall = runner.json(['report']);
      runner.calls.report += 1;
      runner.wallMs.report += reportCall.wallMs;
      report = {
        routeCoverage: reportCall.value.route_coverage ?? null,
        schemaCoverage: reportCall.value.schema_coverage ?? null,
        dropRate: reportCall.value.drop_rate ?? null,
        evidenceMix: reportCall.value.evidence_mix ?? null,
        hygiene: reportCall.value.hygiene ?? null,
        semanticFindings: reportCall.value.semantic_findings?.total ?? null,
      };
    } catch (caught) {
      commandErrors.push({ command: 'report', message: String(caught.message ?? caught) });
    }
  }

  const metrics = aggregateRecords(records);
  const submitCalls = runner.calls.submit;
  const nextCalls = runner.calls.next;
  return {
    meta: {
      script: 'scripts/bench/agent-cost.mjs',
      agent: {
        name: 'scripted drafter (deterministic heuristics in agent-cost.mjs)',
        model: null,
        version: scriptVersion(),
      },
      date: localDate(),
      generatedAt: new Date().toISOString(),
      nasca: { version, binary },
      repo: repoLabel,
      target: { repo: options.target ?? null, commit: meta.git_commit ?? '' },
      tokenApproximation: 'tokens = ceil(utf8_bytes / 4)',
      bytesPerToken: BYTES_PER_TOKEN,
      batch: options.batch,
      maxRetries: options.maxRetries,
      batches,
      toolCalls: runner.calls,
      wallMs: Object.fromEntries(
        Object.entries(runner.wallMs).map(([name, value]) => [name, Number(value.toFixed(1))]),
      ),
      elapsedMs: Number((nowMs() - startedAt).toFixed(1)),
      roundTrips: {
        nextCalls,
        submitCalls,
        total: nextCalls + submitCalls,
        batches: nextCalls,
        retries: metrics.totals.retries,
      },
      delivered: {
        nextResponseBytes: batches.reduce((sum, batch) => sum + batch.responseBytes, 0),
        taskPayloadBytes: batches.reduce((sum, batch) => sum + batch.taskPayloadBytes, 0),
        approxTokens: approxTokens(
          batches.reduce((sum, batch) => sum + batch.responseBytes, 0),
        ),
      },
      assembly,
      verification,
      report,
      commandErrors,
    },
    metrics,
    tasks: records,
  };
}

/** Rebuild the summary of a recorded transcript (no workspace needed). */
export function summarizeTranscript(transcript) {
  const metrics = aggregateRecords(transcript.tasks);
  return { ...transcript, metrics };
}

function main() {
  const options = parseArgs(process.argv.slice(2));
  let summary;
  if (options.fromTranscript) {
    summary = summarizeTranscript(JSON.parse(readFileSync(options.fromTranscript, 'utf8')));
  } else {
    if (!options.repo) throw new Error('--repo is required (or use --from-transcript)');
    summary = runWorkspace(options);
  }
  const text = JSON.stringify(summary, null, 2);
  if (options.out) {
    mkdirSync(dirname(resolve(options.out)), { recursive: true });
    writeFileSync(options.out, `${text}\n`);
  }
  if (!options.quiet) {
    process.stdout.write(options.json ? `${text}\n` : renderSummary(summary));
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  main();
}
