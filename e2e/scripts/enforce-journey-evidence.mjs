#!/usr/bin/env node

// A Playwright run that skips every journey still exits 0, so this gate fails
// closed unless the junit evidence shows real journeys ran.

import { appendFileSync, readFileSync } from 'node:fs';

const JUNIT_PATH = process.env.JUNIT_PATH ?? 'test-results/junit.xml';
const MAX_ALLOWED_SKIPS = Number(process.env.MAX_ALLOWED_SKIPS ?? '12');
const SHARED_CATALOGUE_PUBLISHED = process.env.SHARED_CATALOGUE_PUBLISHED === 'true';
const REAL_NZB_MODE = (process.env.REAL_NZB_MODE ?? '') === 'true';
const REQUIRE_QA_AUTH_TOKEN = (process.env.REQUIRE_QA_AUTH_TOKEN ?? '') === 'true';
const SUMMARY_PATH = process.env.GITHUB_STEP_SUMMARY || null;

const TAG = '[journey-gate]';

const USER_NZB_RETIRED_REASON =
  'user NZB ingest retired; reseeds when admin ingest can seed a curated track on staging';

const ALLOWED_SKIPS = [
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'ingested track carries recording_mbids',
    reason: 'test.fixme in e2e/tests/ingest-play-meter.spec.ts (recording_mbids contract pending)',
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'NZB fixture ingests and appears in the library',
    reason: USER_NZB_RETIRED_REASON,
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'ingested library persists across reload without re-import',
    reason: USER_NZB_RETIRED_REASON,
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'streaming answers byte Ranges with 206 + Content-Range',
    reason: USER_NZB_RETIRED_REASON,
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'usage meter increases after streaming and shows plan metadata',
    reason: USER_NZB_RETIRED_REASON,
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'ingested audio actually plays in the browser',
    reason: USER_NZB_RETIRED_REASON,
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'player UI seek moves the active audio position and playback continues',
    reason: USER_NZB_RETIRED_REASON,
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'Media Session metadata reflects the playing ingested track',
    reason: USER_NZB_RETIRED_REASON,
  },
  {
    file: 'player-queue-order.spec.ts',
    match: 'NZB fixture ingests and appears in the library',
    reason: USER_NZB_RETIRED_REASON,
  },
  {
    file: 'player-queue-order.spec.ts',
    match: 'player queue advances in library-selection order',
    reason: USER_NZB_RETIRED_REASON,
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'over-limit staging account is refused with a plan-limit status',
    reason: USER_NZB_RETIRED_REASON,
  },
];

const SHARED_CATALOGUE_CASE = 'admin-published rich catalogue is shared by two fresh accounts';
const SHARED_CATALOGUE_PARK = {
  file: 'catalogue.spec.ts',
  match: SHARED_CATALOGUE_CASE,
  reason: 'PARKED: shared catalogue requires an admin-consumer publish of a curated matched release on staging; ' +
    'then set SHARED_CATALOGUE_PUBLISHED=true and rerun the post-deploy journey.',
};
const CATALOGUE_CASES = [
  SHARED_CATALOGUE_CASE,
  'catalogue aliases return the same library for each fresh account',
  'catalogue collections expose member-scoped array contracts for a fresh account',
  'Library renders the real API state for a fresh account',
  'Other versions follows the missing music setting across reloads without losing the opened edition',
].map((match) => ({ file: 'catalogue.spec.ts', match }));
const NAMED_JOURNEYS = [...CATALOGUE_CASES, ...ALLOWED_SKIPS];

const REAL_NZB_ALLOWED_SKIPS = [
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'NZB fixture ingests and appears in the library',
    reason:
      'real-NZB mode: RAR set cannot complete ingest (no RAR read in the pipeline) until RAR read lands',
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'ingested library persists across reload without re-import',
    reason: 'real-NZB mode: no completable ingest means no library row to reload',
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'streaming answers byte Ranges with 206 + Content-Range',
    reason: 'real-NZB mode: RAR set yields no streamable track until RAR read lands',
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'usage meter increases after streaming and shows plan metadata',
    reason: 'real-NZB mode: meter needs the deterministic stream the RAR set cannot feed',
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'ingested audio actually plays in the browser',
    reason: 'real-NZB mode: no decodable staged audio until RAR read lands',
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'player UI seek moves the active audio position and playback continues',
    reason: 'real-NZB mode: player seek needs the playback the RAR set cannot feed',
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'Media Session metadata reflects the playing ingested track',
    reason: 'real-NZB mode: metadata read runs during playback the RAR set cannot feed',
  },
  {
    file: 'ingest-play-meter.spec.ts',
    match: 'over-limit staging account is refused with a plan-limit status',
    reason:
      'real-NZB mode: capped stream leg needs a pre-seeded streamable track ' +
      '(the ingest-refusal leg retired with user ingest itself)',
  },
  {
    file: 'player-queue-order.spec.ts',
    match: 'player queue advances in library-selection order',
    reason: 'real-NZB mode: queue order needs 2+ tracks; the RAR set stages one row',
  },
  {
    file: 'player-queue-order.spec.ts',
    match: 'NZB fixture ingests and appears in the library',
    reason: 'real-NZB mode: its ingest leg cannot complete either (no RAR read)',
  },
];

const ACTIVE_ALLOWED_SKIPS = [
  ...ALLOWED_SKIPS,
  ...(!SHARED_CATALOGUE_PUBLISHED ? [SHARED_CATALOGUE_PARK] : []),
  ...(REAL_NZB_MODE ? REAL_NZB_ALLOWED_SKIPS.filter(
    (extra) => !ALLOWED_SKIPS.some(
      (base) => base.file === extra.file && base.match === extra.match,
    ),
  ) : []),
];

const EFFECTIVE_BUDGET = REAL_NZB_MODE ? ACTIVE_ALLOWED_SKIPS.length : MAX_ALLOWED_SKIPS;

function fail(message) {
  process.stdout.write(`${TAG} FAIL: ${message}\n`);
  appendSummary({ verdict: `FAIL: ${message}` });
  process.exit(1);
}

function attr(tag, name) {
  // Anchor on whitespace: a bare `name=` pattern would also match the tail of
  // `classname="..."`. Attributes in junit tags are space-separated.
  const match = tag.match(new RegExp(`(?:\\s)${name}\\s*=\\s*"([^"]*)"`));
  return match ? match[1] : null;
}

function parseCounts(xml) {
  const suites = [...xml.matchAll(/<testsuite\b[^>]*>/g)].map((m) => m[0]);
  if (suites.length === 0) return null;
  let tests = 0;
  let failures = 0;
  let errors = 0;
  let skipped = 0;
  for (const suite of suites) {
    const num = (name) => {
      const raw = attr(suite, name);
      if (raw === null) return 0;
      const parsed = Number(raw);
      return Number.isInteger(parsed) && parsed >= 0 ? parsed : NaN;
    };
    const t = num('tests');
    const f = num('failures');
    const e = num('errors');
    const s = num('skipped');
    if ([t, f, e, s].some((n) => Number.isNaN(n))) return null;
    tests += t;
    failures += f;
    errors += e;
    skipped += s;
  }
  return { tests, failures, errors, skipped };
}

function parseSkippedNames(xml) {
  const names = [];
  const element = /<testcase\b[^>]*\/>|<testcase\b[^>]*>[\s\S]*?<\/testcase>/g;
  for (const m of xml.matchAll(element)) {
    const text = m[0];
    if (!/<skipped[\s>/]/.test(text)) continue;
    const openTag = text.slice(0, text.indexOf('>') + 1);
    const classname = attr(openTag, 'classname');
    const name = attr(openTag, 'name') ?? '(unnamed test)';
    names.push(classname ? `${classname} ${name}` : name);
  }
  return names;
}

function namedJourneyEvidence(xml) {
  const cases = [...xml.matchAll(/<testcase\b[^>]*\/>|<testcase\b[^>]*>[\s\S]*?<\/testcase>/g)];
  return NAMED_JOURNEYS.map((entry) => {
    const matches = cases.filter(([text]) => {
      const openTag = text.slice(0, text.indexOf('>') + 1);
      const file = (attr(openTag, 'classname') ?? '').split(/[\\/]/).pop();
      const name = attr(openTag, 'name') ?? '';
      return file === entry.file && (name === entry.match || name.endsWith(` ${entry.match}`));
    });
    let outcome = 'missing';
    if (matches.length > 1) outcome = 'duplicate';
    else if (matches.length === 1) {
      const text = matches[0][0];
      outcome = /<(?:failure|error)[\s>/]/.test(text)
        ? 'failed'
        : /<skipped[\s>/]/.test(text) ? 'skipped' : 'passed';
    }
    return { ...entry, outcome };
  });
}

let summaryLines = null;

function appendSummary({ verdict }) {
  const lines = summaryLines ?? [];
  const out = ['## Journey evidence', '', ...lines, '', verdict, ''];
  const text = out.join('\n');
  if (SUMMARY_PATH) {
    try {
      appendFileSync(SUMMARY_PATH, text);
    } catch {
    }
  }
  process.stdout.write(`${text}\n`);
}

if (!Number.isInteger(MAX_ALLOWED_SKIPS) || MAX_ALLOWED_SKIPS < 0) {
  fail(`MAX_ALLOWED_SKIPS must be a non-negative integer, got ${process.env.MAX_ALLOWED_SKIPS ?? '(unset)'}.`);
}

const tokenMissing = REQUIRE_QA_AUTH_TOKEN && !process.env.QA_AUTH_TOKEN;
const tokenLine = '- seam token: missing (QA_AUTH_TOKEN unset)';

let xml;
try {
  xml = readFileSync(JUNIT_PATH, 'utf8');
} catch {
  summaryLines = [
    `- junit evidence: absent (${JUNIT_PATH})`,
    '',
    ...(tokenMissing ? [tokenLine, ''] : []),
  ];
  if (tokenMissing) {
    fail(
      'QA_AUTH_TOKEN is not set. The full journey requires the QA test-account ' +
        'seam token, so this configured run stays red instead of passing silently ' +
        '(secret names only — never values).',
    );
  }
  fail(
    `no junit evidence at ${JUNIT_PATH} on a configured run — refusing to pass ` +
      'without journey evidence.',
  );
}

const counts = parseCounts(xml);
if (!counts) {
  summaryLines = [
    `- junit evidence: unparseable (${JUNIT_PATH})`,
    '',
    ...(tokenMissing ? [tokenLine, ''] : []),
  ];
  if (tokenMissing) {
    fail(
      'QA_AUTH_TOKEN is not set. The full journey requires the QA test-account ' +
        'seam token, so this configured run stays red instead of passing silently ' +
        '(secret names only — never values).',
    );
  }
  fail(
    `could not parse testsuite counts from ${JUNIT_PATH} — refusing to pass ` +
      'without legible journey evidence.',
  );
}

const { tests, failures, errors } = counts;
const { skipped } = counts;
const failed = failures + errors;
const ran = tests - skipped;
const skippedNames = parseSkippedNames(xml);
const namedJourneys = namedJourneyEvidence(xml);
const consumedAllowances = new Set();
const unknownSkips = skippedNames.filter((title) => {
  const idx = ACTIVE_ALLOWED_SKIPS.findIndex(
    (entry, i) => !consumedAllowances.has(i) && title.includes(entry.file) && title.includes(entry.match),
  );
  if (idx === -1) return true;
  consumedAllowances.add(idx);
  return false;
});

summaryLines = [
  '| total | ran | skipped | failed |',
  '| --- | --- | --- | --- |',
  `| ${tests} | ${ran} | ${skipped} | ${failed} |`,
  '',
  skippedNames.length > 0
    ? `Skipped (${skippedNames.length} listed in junit evidence):\n${skippedNames.map((n) => `- ${n}`).join('\n')}`
    : 'Skipped: none listed in junit evidence.',
  '',
  `Skip budget (${REAL_NZB_MODE ? 'real-NZB mode' : 'standard mode'}): at most ${EFFECTIVE_BUDGET} ` +
    `from the documented allow-list (${ACTIVE_ALLOWED_SKIPS.map((e) => `"${e.match}"`).join('; ')}).`,
  '',
  '| named case | outcome |',
  '| --- | --- |',
  ...namedJourneys.map((entry) => `| ${entry.file}: ${entry.match} | ${entry.outcome} |`),
  '',
  ...ACTIVE_ALLOWED_SKIPS.filter((_, i) => consumedAllowances.has(i))
    .map((entry) => `- ${entry.file}: ${entry.match} — ${entry.reason}`),
  '',
  'Empty-state controls do not establish populated-library isolation or row rendering. ' +
    'Only the named admin-published two-account case establishes populated shared visibility. ' +
    'A park is not acceptance. Parked M1 legs are skips, never playback or metering proof.',
  '',
  ...(tokenMissing ? [tokenLine, ''] : []),
];

if (tokenMissing) {
  fail(
    'QA_AUTH_TOKEN is not set. The full journey requires the QA test-account ' +
      'seam token, so this configured run stays red instead of passing silently ' +
      '(secret names only — never values).',
  );
}
if (tests === 0) fail('zero journeys ran (no test cases in junit evidence).');
if (ran === 0) {
  fail(`every journey skipped (0 ran, ${skipped} skipped) — staging evidence is empty.`);
}
if (skipped > EFFECTIVE_BUDGET) {
  fail(
    `skip count ${skipped} is above the allow-list budget of ${EFFECTIVE_BUDGET} ` +
      '(every extra skip needs a documented reason).',
  );
}
if (unknownSkips.length > 0) {
  fail(
    `${unknownSkips.length} skipped test(s) outside the allow-list:\n` +
      unknownSkips.map((n) => `- ${n}`).join('\n'),
  );
}
if (skippedNames.length < skipped) {
  fail(
    `${skipped - skippedNames.length} skipped test(s) could not be identified in the ` +
      'junit evidence — refusing to pass on unattributed skips.',
  );
}
if (failed > 0) fail(`${failed} failing test(s) — the journey is red.`);
if (REQUIRE_QA_AUTH_TOKEN) {
  const invalid = namedJourneys.filter((entry) =>
    entry.outcome === 'missing' || entry.outcome === 'duplicate' || entry.outcome === 'failed' ||
    (entry.file === 'catalogue.spec.ts' && entry.outcome !== 'passed' &&
      !(entry.match === SHARED_CATALOGUE_CASE && !SHARED_CATALOGUE_PUBLISHED && entry.outcome === 'skipped')),
  );
  if (invalid.length > 0) {
    fail('required named journey evidence is incomplete:\n' +
      invalid.map((entry) => `- ${entry.file}: ${entry.match} (${entry.outcome})`).join('\n'));
  }
}

appendSummary({ verdict: 'PASS: journey evidence complete (see named outcomes and limitations above).' });
