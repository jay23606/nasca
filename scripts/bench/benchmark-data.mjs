// Parse the benchmark reports in docs/benchmarks/*.mdx into one structured
// dataset. The MDX reports are the single source of truth: every number kept
// here is read out of a measured table or a measured summary line, never
// hand-copied. Consumers:
//
//   scripts/bench/generate-benchmark-index.mjs -> docs/benchmarks/index.mdx
//   scripts/bench/sync-benchmark-data.mjs      -> site/src/data/benchmarks.json
//
// If a report is edited so that a table this parser depends on disappears or
// stops adding up, collection throws instead of emitting stale or guessed data.
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';

/** Report order matches the published benchmarks overview. */
export const REPORTS = [
  { id: 'kindread', file: 'kindread.mdx' },
  { id: 'home-assistant', file: 'home-assistant.mdx' },
  { id: 'express', file: 'express.mdx' },
  { id: 'fastapi', file: 'fastapi.mdx' },
  { id: 'go', file: 'go.mdx' },
  { id: 'keystone', file: 'keystone.mdx' },
  { id: 'reddit-mod', file: 'reddit-mod.mdx' },
  { id: 'poocha', file: 'poocha.mdx' },
  { id: 'fal-ai', file: 'fal-ai.mdx' },
  { id: 'accuracy', file: 'accuracy.mdx' },
  { id: 'bad-drafts', file: 'bad-drafts.mdx' },
  { id: 'agent-cost', file: 'agent-cost.mdx' },
];

const DATE = /(\d{4}-\d{2}-\d{2})/;

function fail(report, message) {
  throw new Error(`${report}: ${message}`);
}

function parseFrontmatter(report, text) {
  const match = /^---\r?\n([\s\S]*?)\r?\n---\r?\n?/.exec(text);
  if (!match) return { data: {}, body: text };
  const data = {};
  for (const line of match[1].split(/\r?\n/)) {
    const entry = /^([A-Za-z0-9_-]+):\s*(.*)$/.exec(line);
    if (!entry) continue;
    let value = entry[2].trim();
    if (
      (value.startsWith('"') && value.endsWith('"')) ||
      (value.startsWith("'") && value.endsWith("'"))
    ) {
      value = value.slice(1, -1);
    }
    data[entry[1]] = value;
  }
  return { data, body: text.slice(match[0].length) };
}

/** Split a document body into sections. Headings inside code fences stay code. */
function splitSections(body) {
  const sections = [];
  let current = { heading: '', lines: [] };
  sections.push(current);
  let inFence = false;
  for (const line of body.split(/\r?\n/)) {
    if (/^\s*```/.test(line)) inFence = !inFence;
    const heading = inFence ? null : /^(#{1,4})\s+(.*)$/.exec(line);
    if (heading) {
      current = { heading: heading[2].trim(), level: heading[1].length, lines: [] };
      sections.push(current);
    } else {
      current.lines.push(line);
    }
  }
  return sections;
}

function findSection(sections, pattern) {
  return sections.find((section) => section.level === 2 && pattern.test(section.heading)) ?? null;
}

/** Split one markdown table row on unescaped pipes. */
function splitRow(line) {
  const cells = [];
  let cell = '';
  for (let index = 0; index < line.length; index += 1) {
    const char = line[index];
    if (char === '\\' && line[index + 1] === '|') {
      cell += '|';
      index += 1;
      continue;
    }
    if (char === '|') {
      cells.push(cell.trim());
      cell = '';
      continue;
    }
    cell += char;
  }
  cells.push(cell.trim());
  if (cells[0] === '') cells.shift();
  if (cells.at(-1) === '') cells.pop();
  return cells;
}

function isSeparator(row) {
  return row.length > 0 && row.every((cell) => /^:?-{3,}:?$/.test(cell));
}

/** All pipe tables in a set of lines, with the line offset they start at. */
function parseTables(lines) {
  const tables = [];
  let index = 0;
  let inFence = false;
  while (index < lines.length) {
    const line = lines[index];
    if (/^\s*```/.test(line)) {
      inFence = !inFence;
      index += 1;
      continue;
    }
    if (inFence || !line.trim().startsWith('|')) {
      index += 1;
      continue;
    }
    const start = index;
    const rows = [];
    while (
      index < lines.length &&
      !/^\s*```/.test(lines[index]) &&
      lines[index].trim().startsWith('|')
    ) {
      rows.push(splitRow(lines[index].trim()));
      index += 1;
    }
    if (rows.length >= 2 && isSeparator(rows[1])) {
      tables.push({ start, header: rows[0], rows: rows.slice(2) });
    }
  }
  return tables;
}

function headerIndex(header, pattern) {
  const index = header.findIndex((cell) => pattern.test(cell));
  return index >= 0 ? index : null;
}

/** `1,976` -> 1976; `3.78%` -> 3.78; `30 bp` -> 0.3. */
function parseNumber(text) {
  const match = /-?\d[\d,]*(?:\.\d+)?/.exec(String(text));
  if (!match) return null;
  return Number(match[0].replaceAll(',', ''));
}

function parsePercent(text) {
  const value = String(text);
  const percent = /(-?\d+(?:\.\d+)?)\s*%/.exec(value);
  if (percent) return Number(percent[1]);
  const basisPoints = /(-?\d+(?:\.\d+)?)\s*(?:basis points|bp)\b/.exec(value);
  if (basisPoints) return Number(basisPoints[1]) / 100;
  return null;
}

function stripMarkdown(text) {
  return text
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/[*_`]/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}

function firstSentence(text) {
  const plain = stripMarkdown(text);
  const match = /^(.+?[.!?])(?:\s|$)/.exec(plain);
  return (match ? match[1] : plain).trim();
}

/** GitHub-style anchor for a heading. */
export function headingAnchor(heading) {
  return heading
    .toLowerCase()
    .trim()
    .replace(/[^\w\s-]/g, '')
    .replace(/\s+/g, '-')
    .replace(/-+/g, '-');
}

/** Text of the `- **Label:** ...` bullet and its continuation lines. */
function bulletText(lines, label) {
  const start = lines.findIndex((line) => line.startsWith(`- **${label}:`));
  if (start < 0) return null;
  const collected = [lines[start].replace(`- **${label}:**`, '').trim()];
  for (let index = start + 1; index < lines.length; index += 1) {
    const line = lines[index];
    if (/^- \*\*/.test(line) || /^#{1,4}\s/.test(line)) break;
    collected.push(line);
  }
  return collected.join('\n').trim();
}

function scorecardRows(sections, report) {
  const section = findSection(sections, /^TL;DR scorecard$/);
  if (!section) return [];
  const table = parseTables(section.lines)[0];
  if (!table) fail(report, 'TL;DR scorecard has no table');
  return table.rows.map((row) => {
    if (row.length !== 2) fail(report, `TL;DR row is not metric/result: ${row.join(' | ')}`);
    return { metric: row[0], result: row[1] };
  });
}

function rowWhere(rows, pattern) {
  return rows.find((row) => pattern.test(row.metric)) ?? null;
}

function parseTarget(rows, body, report) {
  const row = rowWhere(rows, /^Target$/);
  if (!row) {
    // In-repository suites have no Target scorecard row; use the fixture path
    // the report itself names.
    const fixture = /`(tests\/fixtures\/[^`]+)`/.exec(body);
    return {
      repo: fixture ? 'nasca (in-repo fixtures)' : null,
      detail: fixture ? fixture[1] : null,
      commit: null,
    };
  }
  const tokens = [...row.result.matchAll(/`([^`]+)`/g)].map((match) => match[1]);
  const commits = tokens.filter((token) => /^[0-9a-f]{7,40}$/.test(token));
  // Backticked tokens also include version tags and bench-copy paths; only
  // repository names identify a target.
  const repos = tokens.filter(
    (token) =>
      !commits.includes(token) &&
      !/^v?\d+(\.\d+)*$/.test(token) &&
      !token.startsWith('/') &&
      !token.startsWith('~'),
  );
  const commit = repos.length > 1 ? null : (commits[0] ?? null);
  return {
    repo: repos.length > 1 ? `${repos.length} repositories` : (repos[0] ?? null),
    ...(repos.length > 1 ? { repos } : {}),
    detail: row.result,
    commit,
  };
}

function parseNasca(sections, body, report) {
  const method = findSection(sections, /^Method$/);
  const text = method ? bulletText(method.lines, 'Nasca binary') : null;
  const scope = text ?? body;
  const version = /nasca\s+(\d+\.\d+\.\d+)/i.exec(scope)?.[1] ?? null;
  const commit = /commit\s+`([0-9a-f]{7,40})`/.exec(scope)?.[1] ?? null;
  const workingTree = /working tree/i.test(scope);
  return { version, commit, workingTree, detail: text ? stripMarkdown(text) : null };
}

function parseRunDate(sections, body) {
  const method = findSection(sections, /^Method$/);
  if (method) {
    const explicit = /\*\*Date:\*\*\s*(\d{4}-\d{2}-\d{2})/.exec(method.lines.join('\n'));
    if (explicit) return explicit[1];
  }
  const measured = /\bon\s+(\d{4}-\d{2}-\d{2})\b/.exec(body);
  return measured ? measured[1] : null;
}

function parseGateDrops(rows, tables, report) {
  const row = rowWhere(rows, /^Citation-gate drops$/);
  if (row) {
    const proposed = /proposed\s+([\d,]+)/.exec(row.result)?.[1];
    const kept = /kept\s+([\d,]+)/.exec(row.result)?.[1];
    const dropped = /dropped\s+([\d,]+)/.exec(row.result)?.[1];
    if (proposed !== undefined && kept !== undefined && dropped !== undefined) {
      return finishGateDrops(
        report,
        Number(proposed.replaceAll(',', '')),
        Number(kept.replaceAll(',', '')),
        Number(dropped.replaceAll(',', '')),
        parsePercent(row.result),
      );
    }
  }
  // The accuracy report records its gate counts in an aggregate table row.
  for (const table of tables) {
    const proposedAt = headerIndex(table.header, /^Proposed$/);
    const keptAt = headerIndex(table.header, /^Kept$/);
    const droppedAt = headerIndex(table.header, /^Dropped$/);
    if (proposedAt === null || keptAt === null || droppedAt === null) continue;
    const aggregate = table.rows.find((cells) => /aggregate/i.test(cells[0] ?? ''));
    if (!aggregate) continue;
    const rateAt = headerIndex(table.header, /Drop rate/);
    return finishGateDrops(
      report,
      parseNumber(aggregate[proposedAt]),
      parseNumber(aggregate[keptAt]),
      parseNumber(aggregate[droppedAt]),
      rateAt === null ? null : parsePercent(aggregate[rateAt]),
    );
  }
  return null;
}

function finishGateDrops(report, proposed, kept, dropped, recordedPercent) {
  if (proposed !== kept + dropped) {
    fail(report, `gate drops do not add up: proposed ${proposed} != kept ${kept} + dropped ${dropped}`);
  }
  const percent = proposed === 0 ? 0 : (dropped / proposed) * 100;
  if (recordedPercent !== null && Math.abs(percent - recordedPercent) > 0.011) {
    fail(
      report,
      `recorded drop rate ${recordedPercent}% disagrees with dropped/proposed (${percent.toFixed(2)}%)`,
    );
  }
  return { proposed, kept, dropped, percent: Number(percent.toFixed(2)) };
}

function parseRoutes(rows) {
  const row = rowWhere(rows, /^Routes covered \/ total/);
  if (row) {
    const match = /(\d+)\s+covered\s*\/\s*(\d+)\s+route tasks/.exec(row.result);
    if (match) {
      const excluded = /(\d+)\s+excluded/.exec(row.result);
      return {
        covered: Number(match[1]),
        total: Number(match[2]),
        excluded: excluded ? Number(excluded[1]) : null,
        metric: row.metric,
        result: row.result,
      };
    }
  }
  const express = rowWhere(rows, /^Route tasks$/);
  if (express) {
    const enqueued = /routes_enqueued:\s*(\d+)/.exec(express.result);
    const coverage = /(\d+)\s+done\s*\/\s*(\d+)\s+total/.exec(express.result);
    if (enqueued && coverage) {
      const excluded = /(\d+)\s+excluded/.exec(express.result);
      return {
        covered: Number(coverage[1]),
        total: Number(coverage[2]),
        excluded: excluded ? Number(excluded[1]) : null,
        metric: express.metric,
        result: express.result,
      };
    }
  }
  return null;
}

function parseSchemas(rows) {
  for (const row of rows) {
    if (!/^(Schemas|Schema tasks)$/.test(row.metric)) continue;
    const discovered = /(\d+)\s+(?:discovered|TypeScript interfaces discovered)/.exec(row.result);
    const drafted = /(\d+)\s+drafted/.exec(row.result);
    if (discovered) {
      return {
        discovered: Number(discovered[1]),
        drafted: drafted ? Number(drafted[1]) : null,
        result: row.result,
      };
    }
  }
  return null;
}

function parseCompleteness(body, report) {
  const lines = body.split(/\r?\n/);
  const tables = parseTables(lines);
  for (const table of tables) {
    const knownAt = headerIndex(table.header, /^Known$/);
    const absentAt = headerIndex(table.header, /^Absent$/);
    const unknownAt = headerIndex(table.header, /^Unknown$/);
    const naAt = headerIndex(table.header, /^Not applicable$/);
    const denominatorAt = headerIndex(table.header, /^Denominator$/);
    const documentedAt = headerIndex(table.header, /^Documented/);
    if (
      knownAt === null ||
      absentAt === null ||
      unknownAt === null ||
      naAt === null ||
      denominatorAt === null ||
      documentedAt === null
    ) {
      continue;
    }
    if (headerIndex(table.header, /^Capability$/) !== null) continue; // per-capability detail
    let cells;
    if (headerIndex(table.header, /^Case$/) !== null) {
      cells = table.rows.find((row) => /aggregate/i.test(row[0] ?? ''));
    } else {
      cells = table.rows[0];
    }
    if (!cells) continue;
    const documentedCell = cells[documentedAt];
    const documented =
      /%/.test(documentedCell) ? parseNumber(documentedCell) : parseNumber(documentedCell) / 100;
    const known = parseNumber(cells[knownAt]);
    const unknown = parseNumber(cells[unknownAt]);
    const denominator = parseNumber(cells[denominatorAt]);
    if (denominator !== known + unknown) {
      fail(report, `completeness denominator ${denominator} != known ${known} + unknown ${unknown}`);
    }
    const expected = denominator === 0 ? 0 : (known / denominator) * 100;
    if (Math.abs(documented - expected) > 0.01) {
      fail(
        report,
        `documented rate ${documented}% disagrees with known/denominator (${expected.toFixed(2)}%)`,
      );
    }
    const before = lines.slice(Math.max(0, table.start - 30), table.start).join('\n');
    const date = DATE.exec(before)?.[1] ?? null;
    return {
      known,
      absent: parseNumber(cells[absentAt]),
      unknown,
      notApplicable: parseNumber(cells[naAt]),
      denominator,
      documented: Number(documented.toFixed(2)),
      date,
    };
  }
  return null;
}

function parseAccuracy(tables) {
  for (const table of tables) {
    if (headerIndex(table.header, /^Mean F1$/) === null) continue;
    const aggregate = table.rows.find((row) => /aggregate/i.test(row[0] ?? ''));
    if (!aggregate) continue;
    const metrics = {};
    table.header.forEach((name, index) => {
      metrics[name] = (aggregate[index] ?? '').replaceAll('**', '');
    });
    return {
      metrics,
      cases: table.rows.filter((row) => !/aggregate/i.test(row[0] ?? '')).length,
      meanF1: metrics['Mean F1'] ?? null,
      operationF1: metrics['Ops F1'] ?? null,
      schemaRecall: metrics['Schemas R'] ?? null,
      securityRecall: metrics['Security R'] ?? null,
      evidence: metrics['Evidence'] ?? null,
    };
  }
  return null;
}

/** Confirmed live-probe elements and the report total, from the evidence mix row. */
function parseObserved(rows) {
  const row = rowWhere(rows, /^Evidence mix$/);
  if (!row) return null;
  const count = /after live probing:[^;]*?(\d+)\s+`observed`/.exec(row.result)?.[1];
  if (count === undefined) return null;
  const total = /report total ([\d,]+)/.exec(row.result)?.[1];
  return {
    count: Number(count),
    total: total === undefined ? null : Number(total.replaceAll(',', '')),
  };
}

/** The Vimanam build a report used for check/drift/skill-tree commands. */
function parseVimanam(body) {
  // Only the provenance lines that record the binary actually used (the
  // "Vimanam binary" bullet, provenance lines, or "Version and commit"
  // entries) count. A report that merely mentions Vimanam stays `not used`.
  const lines = body.split('\n').filter((line) =>
    /Vimanam binary|Provenance|Version and commit|configured Vimanam binary/i.test(line),
  );
  const scoped = lines.join('\n');
  const version = /\bvimanam\s+(\d+\.\d+\.\d+)\b/i.exec(scoped)?.[1] ?? null;
  if (!version) return null;
  const commit = /noemaforge\/vimanam`[^\n]*?\b([0-9a-f]{7,40})\b/.exec(scoped)?.[1] ?? null;
  return { version, commit };
}

function parseAdversarial(body, tables, report) {
  const table = tables.find((candidate) => headerIndex(candidate.header, /^Verdict$/) !== null);
  if (!table) return null;
  const verdictAt = headerIndex(table.header, /^Verdict$/);
  const verdicts = table.rows.map((row) => row[verdictAt]);
  const count = (pattern) => verdicts.filter((verdict) => pattern.test(verdict)).length;
  const gate = count(/^caught \(gate\)/);
  const downstream = count(/^caught \(downstream\)/);
  const prevented = count(/^prevented$/);
  const missed = count(/MISSED \(known\)/);
  const validKept = count(/^pass$/);
  const caught = gate + downstream + prevented;
  const badTotal = caught + missed;

  const summary = /\*\*Caught (\d+) of (\d+) bad drafts\*\*[^]*?(\d+) by the citation gate,\s*(\d+) by a later stage,\s*(\d+) prevented/.exec(
    body,
  );
  const misses = /\*\*(\d+) known misses\*\*/.exec(body);
  const valid = /\*\*Valid drafts kept:\*\*\s*(\d+) of (\d+)/.exec(body);
  if (!summary || !misses || !valid) {
    fail(report, 'adversarial summary line is missing or changed shape');
  }
  const checks = [
    [Number(summary[1]), caught, 'caught'],
    [Number(summary[2]), badTotal, 'bad drafts'],
    [Number(summary[3]), gate, 'gate drops'],
    [Number(summary[4]), downstream, 'downstream catches'],
    [Number(summary[5]), prevented, 'prevented'],
    [Number(misses[1]), missed, 'known misses'],
    [Number(valid[1]), validKept, 'valid drafts kept'],
  ];
  for (const [recorded, measured, label] of checks) {
    if (recorded !== measured) {
      fail(report, `${label}: summary says ${recorded}, scorecard rows measure ${measured}`);
    }
  }
  return { caught, badTotal, gate, downstream, prevented, missed, validKept, validTotal: Number(valid[2]) };
}

function parseCost(rows, sections) {
  const items = [];
  for (const row of rows) {
    if (/cost|wall time|tokens|elapsed/i.test(row.metric)) items.push(row);
  }
  for (const section of sections) {
    if (section.level === 2 && /^(cost|timing)/i.test(section.heading)) {
      items.push({ metric: section.heading, result: 'recorded in the report' });
    }
  }
  return items.length > 0
    ? { recorded: true, items }
    : { recorded: false, note: 'not recorded yet (issue #120)' };
}

function parseLimitations(sections) {
  const section = findSection(sections, /^(Honest limits|Known misses)/);
  if (!section) return { anchor: null, entries: [] };
  const text = section.lines.join('\n');
  const entries = [];
  if (/^- /m.test(text)) {
    let current = null;
    for (const line of section.lines) {
      if (/^- /.test(line)) {
        if (current) entries.push(current);
        current = line.replace(/^-\s*/, '');
      } else if (current && line.trim() !== '') {
        current += `\n${line}`;
      }
    }
    if (current) entries.push(current);
  } else {
    const paragraph = section.lines.join('\n').trim();
    if (paragraph) entries.push(paragraph);
  }
  return {
    anchor: headingAnchor(section.heading),
    heading: section.heading,
    entries: entries
      .map((entry) => {
        const bold = /^\*\*(.+?)\*\*/.exec(entry);
        return {
          title: bold ? firstSentence(bold[1]) : firstSentence(entry),
          detail: stripMarkdown(bold ? entry.slice(bold[0].length) : entry),
        };
      })
      .filter((entry) => entry.title !== ''),
  };
}

function fencedBlocks(sections) {
  const blocks = [];
  for (const section of sections) {
    let current = null;
    for (const line of section.lines) {
      if (/^```/.test(line.trim())) {
        if (current) {
          blocks.push({ section, lines: current });
          current = null;
        } else {
          current = [];
        }
        continue;
      }
      if (current) current.push(line.replace(/\s+$/, ''));
    }
  }
  return blocks;
}

function parseReproduce(sections) {
  const blocks = fencedBlocks(sections);
  const reproduceSection = blocks.find(
    (block) => block.section.level === 2 && /^Reproduc/.test(block.section.heading),
  );
  const fallback = blocks.find((block) =>
    block.lines.some((line) => /^(scripts\/|cargo test)/.test(line.trim())),
  );
  const chosen = reproduceSection ?? fallback;
  if (!chosen) return { lines: [], short: null };
  const lines = chosen.lines.filter((line) => line.trim() !== '');
  const shortLine = lines.find((line) => /^(scripts\/|cargo test)/.test(line.trim()));
  const short = shortLine ? shortLine.trim().replace(/\s+#.*$/, '') : null;
  return { lines, short };
}

function headline(report) {
  if (report.accuracy) {
    return `Mean F1 ${report.accuracy.meanF1} (operations ${report.accuracy.operationF1}, schemas ${report.accuracy.schemaRecall}, security ${report.accuracy.securityRecall})`;
  }
  if (report.adversarial) {
    const { caught, badTotal, missed, validKept, validTotal } = report.adversarial;
    return `${caught}/${badTotal} bad drafts caught, ${missed} known misses, ${validKept}/${validTotal} valid kept`;
  }
  const group = (value) => String(value).replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  const parts = [];
  if (report.routes) parts.push(`${report.routes.covered}/${report.routes.total} route tasks covered`);
  if (report.gate) parts.push(`${group(report.gate.dropped)}/${group(report.gate.proposed)} elements dropped (${report.gate.percent.toFixed(2)}%)`);
  return parts.join(' · ');
}

async function collectReport(repoRoot, entry) {
  const path = join(repoRoot, 'docs/benchmarks', entry.file);
  const text = await readFile(path, 'utf8');
  const { data: frontmatter, body } = parseFrontmatter(entry.id, text);
  const sections = splitSections(body);
  const lines = body.split(/\r?\n/);
  const tables = parseTables(lines);
  const scorecard = scorecardRows(sections, entry.id);

  const target = parseTarget(scorecard, body, entry.id);
  const nasca = parseNasca(sections, body, entry.id);
  const runDate = parseRunDate(sections, body);
  const completeness = parseCompleteness(body, entry.id);
  const gate = parseGateDrops(scorecard, tables, entry.id);
  const routes = parseRoutes(scorecard);
  const schemas = parseSchemas(scorecard);
  const accuracy = parseAccuracy(tables);
  const adversarial = parseAdversarial(body, tables, entry.id);
  const limitations = parseLimitations(sections);
  const reproduce = parseReproduce(sections);
  const observed = parseObserved(scorecard);
  const vimanam = parseVimanam(body);
  const caveatRow = rowWhere(scorecard, /Headline caveat|Honest caveats/);

  if (!frontmatter.title) fail(entry.id, 'frontmatter has no title');
  if (!target.repo) fail(entry.id, 'no target repository or fixture path could be read');
  if (reproduce.lines.length === 0) fail(entry.id, 'no reproduction commands could be read');
  if (!completeness && /contract completeness/i.test(body)) {
    fail(entry.id, 'a contract-completeness section exists but no completeness table parsed');
  }
  if (entry.id === 'accuracy' && (!accuracy || !gate || !completeness)) {
    fail(entry.id, 'expected an aggregate accuracy row, gate counts, and completeness totals');
  } else if (entry.id === 'bad-drafts' && !adversarial) {
    fail(entry.id, 'expected a parseable adversarial scorecard');
  } else if (!['accuracy', 'bad-drafts'].includes(entry.id)) {
    if (scorecard.length === 0) fail(entry.id, 'no TL;DR scorecard rows');
    if (!routes || !schemas || !gate) {
      fail(entry.id, 'expected route, schema, and citation-gate rows in the TL;DR scorecard');
    }
  }

  const report = {
    id: entry.id,
    source: `docs/benchmarks/${entry.file}`,
    title: frontmatter.title,
    description: frontmatter.description ?? '',
    target,
    runDate,
    nasca,
    vimanam,
    scorecard,
    routes,
    schemas,
    gate,
    observed,
    completeness,
    accuracy,
    adversarial,
    cost: parseCost(scorecard, sections),
    headlineCaveat: caveatRow ? caveatRow.result : null,
    limitations: limitations.entries,
    limitationsAnchor: limitations.anchor,
    limitationsHeading: limitations.heading ?? null,
    reproduce,
  };
  report.headline = headline(report);
  return report;
}

/** Collect every benchmark report. Throws when a report stops parsing cleanly. */
export async function collectBenchmarks(repoRoot) {
  const reports = [];
  for (const entry of REPORTS) reports.push(await collectReport(repoRoot, entry));
  return {
    generatedFrom: REPORTS.map((entry) => `docs/benchmarks/${entry.file}`),
    reports,
  };
}
