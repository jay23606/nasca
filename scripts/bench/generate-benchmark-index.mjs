#!/usr/bin/env node
// Generate docs/benchmarks/index.mdx from the measured tables in the other
// benchmark reports. The reports are the single source of truth; this script
// only arranges what they already state.
//
// Usage:
//   node scripts/bench/generate-benchmark-index.mjs           regenerate the page
//   node scripts/bench/generate-benchmark-index.mjs --check   fail if it drifted
import { readFile, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { collectBenchmarks } from './benchmark-data.mjs';

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const outputPath = join(repoRoot, 'docs/benchmarks/index.mdx');

const shortCommit = (commit) => (commit ? `\`${commit.slice(0, 7)}\`` : 'not recorded');

function displayName(report) {
  if (report.id === 'bad-drafts') return 'Adversarial drafts';
  return report.title.replace(/ Benchmark$/, '');
}

function formatCount(value) {
  return String(value).replace(/\B(?=(\d{3})+(?!\d))/g, ',');
}

function formatDate(date) {
  return date ?? 'not recorded';
}

function formatNasca(nasca) {
  const version = nasca.version ? `nasca ${nasca.version}` : null;
  const commit = nasca.commit ? `@ \`${nasca.commit.slice(0, 7)}\`` : null;
  if (nasca.workingTree) {
    return [version, 'working tree', commit ? `(based on ${commit})` : '(commit not recorded)']
      .filter(Boolean)
      .join(' ');
  }
  if (version && commit) return `${version} ${commit}`;
  return version ?? commit ?? 'not recorded';
}

function formatVimanam(vimanam) {
  if (!vimanam) return 'not used';
  const commit = vimanam.commit ? ` @ \`${vimanam.commit.slice(0, 7)}\`` : '';
  return `vimanam ${vimanam.version}${commit}`;
}

function formatTarget(target) {
  if (target.repo && target.commit) return `\`${target.repo}\` @ ${shortCommit(target.commit)}`;
  if (target.repo) return `\`${target.repo}\``;
  return 'not recorded';
}

function formatGate(gate) {
  if (!gate) return 'not recorded';
  return `${formatCount(gate.dropped)} / ${formatCount(gate.proposed)} dropped (${gate.percent.toFixed(2)}%)`;
}

function formatCompleteness(completeness) {
  return completeness ? `${completeness.documented.toFixed(2)}%` : 'not measured';
}

/** Escape the MDX-sensitive characters that are not inside a code span. */
function mdxText(value) {
  return String(value)
    .split(/(`[^`]*`)/g)
    .map((part) =>
      part.startsWith('`')
        ? part
        : part.replaceAll('{', '\\{').replaceAll('}', '\\}').replaceAll('<', '&lt;'),
    )
    .join('');
}

/** One markdown table cell: inline-safe, and never able to split the row. */
function cell(value) {
  return mdxText(String(value).replace(/\s*\n\s*/g, ' '))
    .replaceAll('|', '\\|')
    .trim();
}

const reportHref = (report, anchor = '') =>
  `./${report.id}.mdx${anchor ? `#${anchor}` : ''}`;

function table(header, rows) {
  return [
    `| ${header.join(' | ')} |`,
    `| ${header.map(() => '---').join(' | ')} |`,
    ...rows.map((row) => `| ${row.map(cell).join(' | ')} |`),
  ];
}

function fenced(lines) {
  return ['```sh', ...lines, '```'];
}

/** Render the generated benchmark overview for one collected dataset. */
export function renderIndex(data) {
  const reports = data.reports;
  const byId = Object.fromEntries(reports.map((report) => [report.id, report]));

  const atAGlance = table(
    ['Report', 'Repository under test', 'Run date', 'Nasca', 'Gate drops', 'Completeness', 'Headline'],
    reports.map((report) => [
      `[${displayName(report)}](${reportHref(report)})`,
      formatTarget(report.target),
      formatDate(report.runDate),
      formatNasca(report.nasca),
      formatGate(report.gate),
      formatCompleteness(report.completeness),
      report.headline || 'see the report',
    ]),
  );

  const commits = table(
    ['Report', 'Repository under test', 'Run date', 'Nasca', 'Vimanam (check/drift)', 'Report'],
    reports.map((report) => [
      displayName(report),
      report.target.detail
        ? mdxText(
            report.target.detail.includes('`')
              ? report.target.detail
              : `\`${report.target.detail}\``,
          )
        : formatTarget(report.target),
      formatDate(report.runDate),
      formatNasca(report.nasca),
      formatVimanam(report.vimanam),
      `[Read](${reportHref(report)})`,
    ]),
  );

  const accuracy = byId.accuracy;
  const accuracyTable = accuracy?.accuracy
    ? table(
        ['Metric', 'Aggregate'],
        Object.entries(accuracy.accuracy.metrics)
          .filter(([metric]) => metric !== 'Case')
          .map(([metric, value]) => [metric, value]),
      )
    : null;

  const adversarial = byId['bad-drafts']?.adversarial;
  const adversarialTable = adversarial
    ? table(
        ['Outcome', 'Count'],
        [
          ['Bad drafts caught by the citation gate', adversarial.gate],
          ['Caught by a later stage', adversarial.downstream],
          ['Prevented before it could be trusted', adversarial.prevented],
          ['Known misses (kept and not flagged)', adversarial.missed],
          ['Total bad drafts', adversarial.badTotal],
          ['Valid drafts kept', `${adversarial.validKept} of ${adversarial.validTotal}`],
        ],
      )
    : null;

  const completenessTable = table(
    ['Report', 'Measured', 'Known', 'Absent', 'Unknown', 'Not applicable', 'Denominator', 'Documented'],
    reports.map((report) => {
      if (!report.completeness) {
        return [displayName(report), 'not measured', '—', '—', '—', '—', '—', '—'];
      }
      const completeness = report.completeness;
      return [
        displayName(report),
        formatDate(completeness.date),
        completeness.known,
        completeness.absent,
        completeness.unknown,
        completeness.notApplicable,
        completeness.denominator,
        `${completeness.documented.toFixed(2)}%`,
      ];
    }),
  );

  const reproduceSections = reports.flatMap((report) => [
    `### ${displayName(report)}`,
    '',
    report.reproduce.short
      ? `One-line entry point: \`${report.reproduce.short}\`. The full recorded recipe:`
      : 'The full recorded recipe:',
    '',
    ...(report.reproduce.lines.length > 0
      ? fenced(report.reproduce.lines)
      : ['_No recipe recorded._']),
    '',
  ]);

  const limitationsSections = reports.flatMap((report) => {
    if (report.limitations.length === 0) return [];
    const anchor = report.limitationsAnchor ? `#${report.limitationsAnchor}` : '';
    return [
      `### ${displayName(report)}`,
      '',
      `[${report.limitations.length} documented limit${report.limitations.length === 1 ? '' : 's'}](${reportHref(report)}${anchor}) in the report:`,
      '',
      ...report.limitations.map((limitation) => `- ${mdxText(limitation.title)}`),
      '',
    ];
  });

  const readingList = reports.map(
    (report) =>
      `- [${report.title}](${reportHref(report)}) - ${mdxText(report.description || 'measured report')}`,
  );

  const accuracyCases = accuracy?.accuracy?.cases;
  const observed = byId.kindread?.observed;
  const allCostsMissing = reports.every((report) => !report.cost.recorded);

  return [
    '---',
    'title: "Benchmarks"',
    'description: "Generated benchmark dashboard: measured results, repository and Nasca commits, run dates, contract completeness, known limitations, and a reproduce command for every benchmark."',
    '---',
    '',
    'import BenchmarkDashboard from \'../../../components/BenchmarkDashboard.astro\';',
    '',
    'Every number in the Nasca benchmarks comes from a recorded end-to-end run;',
    'nothing is estimated. (The agent-cost report is the one exception, and says',
    'so itself: its token counts are labelled approximations, `ceil(bytes / 4)`,',
    'because no model ran.) This overview is generated from the measured tables',
    'and summary lines of the reports below by',
    '`scripts/bench/generate-benchmark-index.mjs`; the site build runs that script',
    'with `--check` and fails if the reports and this page drift. Edit the reports,',
    'then regenerate:',
    '',
    '```sh',
    'node scripts/bench/generate-benchmark-index.mjs',
    '```',
    '',
    '<BenchmarkDashboard />',
    '',
    '## At a glance',
    '',
    ...atAGlance,
    '',
    ...(allCostsMissing
      ? [
          'Cost and time are not recorded yet for any run. Issue #120 tracks agent-cost',
          'and extraction-efficiency rows (agent and model, wall time, tokens or cost,',
          'tool calls, submissions and requeues); the dashboard picks them up',
          'automatically once a report records them.',
          '',
        ]
      : []),
    '## Repositories and commits',
    '',
    ...commits,
    '',
    'Working-tree runs are marked as such; the base commit is shown when the report',
    'records one, and a bare working tree says so instead of guessing. Dates are the',
    'report\'s recorded run date.',
    '',
    'What those numbers do and do not guarantee is stated in the',
    '[trust model](../trust-model.mdx); each report\'s own limitations are linked',
    'below. Where an assembled spec was retained it is also validated independently',
    'against the official OpenAPI 3.1 JSON Schema: the [Express report](./express.mdx)',
    'records that result and its path-template findings, while no assembled spec',
    'artifact existed for the Kindread or Home Assistant runs, so those reports',
    'record no validation result rather than claiming one.',
    '',
    '## Accuracy and adversarial scorecards',
    '',
    '### Accuracy aggregate',
    '',
    accuracyTable
      ? [
          'Assembled contracts scored against hand-written expected contracts on',
          accuracyCases === undefined
            ? `the fixtures ([full report](${reportHref(accuracy)})):`
            : `${accuracyCases} fixture${accuracyCases === 1 ? '' : 's'} ([full report](${reportHref(accuracy)})):`,
          '',
          ...accuracyTable,
        ]
      : ['_No accuracy table found._'],
    '',
    '### Adversarial drafts',
    '',
    adversarialTable
      ? [
          'Deliberately bad drafts through the real gate, submission, assembly,',
          `re-verification and probe reconciliation ([full scorecard](${reportHref(byId['bad-drafts'])})):`,
          '',
          ...adversarialTable,
        ]
      : ['_No adversarial scorecard found._'],
    '',
    '## Contract completeness',
    '',
    '`known` counts capabilities with evidence, `unknown` counts ones that are',
    'missing or cannot be determined, `absent` counts positively established',
    'non-elements, and `not applicable` counts capabilities that cannot apply. The',
    'denominator is `known + unknown`.',
    '',
    ...completenessTable,
    '',
    '## Reproduce this row',
    '',
    'Every recipe below is copied from the report itself (its reproduction',
    'section, or its method when that is where the commands are recorded).',
    '',
    ...reproduceSections,
    '## Known limitations',
    '',
    'The titles are the report\'s own limitation headings; follow the link for the',
    'measured detail and caveats.',
    '',
    ...limitationsSections,
    '## Method',
    '',
    'Each run starts from an isolated copy of the target repository (under `/tmp`,',
    'so the real checkout stays clean) and drives the same pipeline the docs',
    'describe:',
    '',
    '1. `init` and `discover` on the real tree, with include globs where the',
    '   repository is large.',
    '2. Claim schema tasks first, then route tasks, and draft typed',
    '   `DraftFragment` JSON from each task\'s `source_spans` over the stdio MCP',
    '   server.',
    '3. Submit every fragment through the citation gate. Any dropped element is',
    '   re-read against the source and resubmitted under the same `claim_id`.',
    '4. `assemble` to emit `openapi.yaml` plus `evidence.json`, then `report` for',
    '   the scorecard.',
    '5. Probe an explicit local probe plan against a running server, then',
    '   `check` with a Vimanam binary that provides `surface`.',
    '',
    'The reports quote the verbatim `nasca report --json` scorecards, the probe',
    'plans, the requeue payloads, and the caveats. `proposed = kept + dropped` holds',
    'in every run, and the drop rate is `dropped / proposed` in basis points.',
    '',
    '## What "observed" means',
    '',
    '`observed:N` is an evidence grade, not a drafting input. A live probe sends a',
    'request from an explicit probe plan and reconciles the response against',
    'already-kept, verified elements:',
    '',
    '- A **confirmed** element keeps its original `file:line` citation and its grade',
    '  becomes `observed:N`, where `N` counts the confirming probes. Nothing is ever',
    '  drafted as `observed`, and probing never creates new spec elements.',
    '- A **mismatch** does not change the element. It enqueues a sanitized requeue',
    '  task (`typeMismatch`, `undocumentedField`, and similar reasons) for an agent',
    '  to fix under the normal claim loop.',
    '- An **optional, absent** documented property counts as confirmed; a skipped',
    '  step (for example a bootstrap step with no stored route target) upgrades',
    '  nothing.',
    '',
    ...(observed
      ? [
          `So "${observed.count} observed elements" means ${observed.count} report elements were confirmed by a live`,
          observed.total === null
            ? 'probe, out of the elements in the Kindread report; the remaining'
            : `probe, out of the ${formatCount(observed.total)} elements in the Kindread report; the remaining`,
          'elements keep their `static`, `cited`, or `inferred` grades. The counts are',
          'report totals and exclude the extra cited security-scheme element that',
          '`evidence.json` carries (see each report\'s assembly section).',
        ]
      : [
          'The `observed:N` grade is counted per element, and only a live probe can',
          'earn it; `evidence.json` may carry an extra cited security-scheme element',
          'that the report totals exclude (see each report\'s assembly section).',
        ]),
    '',
    '## Reading the reports',
    '',
    ...readingList,
    '',
    'Each report ends with a reproduction section and an honest-limits section.',
    'Where a number is a limitation of the draft or of discovery, the report says so',
    'rather than presenting it as a success.',
    '',
  ].flat(Infinity).join('\n');
}

const isMain =
  process.argv[1] !== undefined &&
  import.meta.url === pathToFileURL(resolve(process.argv[1])).href;

if (isMain) {
  const checkOnly = process.argv.includes('--check');
  const data = await collectBenchmarks(repoRoot);
  const generated = renderIndex(data);
  if (checkOnly) {
    let current = '';
    try {
      current = await readFile(outputPath, 'utf8');
    } catch {
      // Missing file is drift too.
    }
    if (current !== generated) {
      console.error(
        'docs/benchmarks/index.mdx is out of date with the benchmark reports.\n' +
          'Run: node scripts/bench/generate-benchmark-index.mjs',
      );
      process.exit(1);
    }
    console.log('docs/benchmarks/index.mdx is in sync with the benchmark reports');
  } else {
    await writeFile(outputPath, generated);
    console.log(`wrote ${outputPath}`);
  }
}
