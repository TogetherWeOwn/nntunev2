const SCHEMA_VERSION = 1;
const EXPECTED_SERVICE = 'api';
const EXPECTED_ENVIRONMENT = 'staging';
const BREACH = 'breach';

const DECIMAL_RE = /^\d+\.\d{4}$/;
const LOGS_URL_RE = /^https?:\/\/[A-Za-z0-9.-]+(?::[0-9]+)?(?:\/[A-Za-z0-9._~/-]*)?$/;
const WINDOW_LABEL_RE = /^DO receive-time \[([0-9T.Z:-]{24}), ([0-9T.Z:-]{24})\)(?: failures only)?$/;
const ERROR_CLASS_RE = /^[a-z][a-z0-9_]{0,63}$/;
const RELEASE_RE = /^(?:[0-9a-f]{40}|unknown)$/;
const ROUTE_RE = /^(?:[A-Z]+ \/[A-Za-z0-9._~/{}-]*|unknown)$/;
const RULE_RE = /^(?:overall|error_class:[a-z][a-z0-9_]{0,63}|release:(?:[0-9a-f]{40}|unknown))$/;
const DECIMAL_SCALE = 10000;
const DECIMAL_PLACES = 4;
const MAX_EXACT_TOTAL = 450000000000;

const CONTENT_MAX = 2000;
const PAYLOAD_MAX = 6000;
const TITLE_MAX = 256;
const FIELD_NAME_MAX = 256;
const FIELD_VALUE_MAX = 1024;

const FULL_CAPS = {
  rules: 10,
  buckets: 5,
  label: 1024,
  logs: 1024,
  ruleLength: 200,
  keyLength: 200,
  decimal: 64,
};
const CAP_SCHEDULE = [
  { buckets: 3 },
  { rules: 5, buckets: 2 },
  { rules: 3, buckets: 1, label: 512, logs: 512 },
  { rules: 2, label: 256, logs: 256, ruleLength: 100, keyLength: 100 },
  { rules: 1, label: 128, ruleLength: 64, keyLength: 64 },
  { buckets: 0, label: 64 },
];
const MINIMAL_CAPS = {
  rules: 1,
  buckets: 0,
  label: 64,
  logs: 256,
  ruleLength: 64,
  keyLength: 64,
  decimal: 16,
};

const DIMENSIONS = ['by_error_class', 'by_release', 'by_route'];
const DIMENSION_TITLES = ['Top error classes', 'Top releases', 'Top routes'];
const DIMENSION_KEYS = [ERROR_CLASS_RE, RELEASE_RE, ROUTE_RE];

function isRecord(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function extractRational(value) {
  try {
    if (!isRecord(value)) return null;
    const failed = value.failed;
    const total = value.total;
    if (typeof failed !== 'number' || !Number.isInteger(failed) || failed < 0) return null;
    if (typeof total !== 'number' || !Number.isInteger(total) || total < 1) return null;
    if (failed > total) return null;
    return { failed, total };
  } catch {
    return null;
  }
}

function extractRules(thresholds) {
  try {
    if (!isRecord(thresholds)) return null;
    const rules = thresholds.breached_rules;
    if (!Array.isArray(rules)) return null;
    const length = rules.length;
    if (!Number.isInteger(length) || length < 1 || length > 129) return null;
    const out = [];
    for (let i = 0; i < length; i += 1) {
      const rule = rules[i];
      if (typeof rule !== 'string' || !RULE_RE.test(rule)) return null;
      out.push(rule);
    }
    return out;
  } catch {
    return null;
  }
}

function extractBucketKeys(dimension, keyPattern) {
  try {
    if (!isRecord(dimension)) return null;
    const buckets = dimension.buckets;
    if (!Array.isArray(buckets)) return null;
    const length = buckets.length;
    if (!Number.isInteger(length) || length < 0 || length > 32) return null;
    const entries = [];
    for (let i = 0; i < length; i += 1) {
      const bucket = buckets[i];
      if (!isRecord(bucket)) return null;
      const key = bucket.key;
      if (typeof key !== 'string' || key.length > 128 || !keyPattern.test(key)) return null;
      const failed = bucket.failed;
      const score = typeof failed === 'number' && Number.isInteger(failed) && failed >= 0 ? failed : 0;
      entries.push({ key, score });
    }
    entries.sort((a, b) => {
      if (a.score !== b.score) return a.score > b.score ? -1 : 1;
      if (a.key === b.key) return 0;
      return a.key < b.key ? -1 : 1;
    });
    return entries.map((entry) => entry.key);
  } catch {
    return null;
  }
}

function formatRateDecimal(failed, total) {
  const numerator = failed * 2 * DECIMAL_SCALE + total;
  const denominator = 2 * total;
  const scaled = (numerator - (numerator % denominator)) / denominator;
  const whole = (scaled - (scaled % DECIMAL_SCALE)) / DECIMAL_SCALE;
  const frac = scaled % DECIMAL_SCALE;
  return `${whole}.${(`000${frac}`).slice(-DECIMAL_PLACES)}`;
}

function extractVerdict(verdict) {
  try {
    if (!isRecord(verdict)) return null;
    if (verdict.schema_version !== SCHEMA_VERSION) return null;
    if (verdict.service !== EXPECTED_SERVICE) return null;
    if (verdict.environment !== EXPECTED_ENVIRONMENT) return null;
    if (verdict.verdict !== BREACH) return null;
    if (verdict.reason !== BREACH) return null;
    const counts = extractRational(verdict.counts);
    if (counts === null || counts.failed === 0) return null;
    const rate = verdict.rate;
    const rateRational = extractRational(rate);
    if (rateRational === null) return null;
    if (rateRational.failed !== counts.failed || rateRational.total !== counts.total) return null;
    const decimal = rate.decimal;
    if (typeof decimal !== 'string' || !DECIMAL_RE.test(decimal)) return null;
    if (counts.total > MAX_EXACT_TOTAL) return null;
    if (decimal !== formatRateDecimal(counts.failed, counts.total)) return null;
    const rules = extractRules(verdict.thresholds);
    if (rules === null) return null;
    const breakdowns = verdict.breakdowns;
    if (!isRecord(breakdowns)) return null;
    const bucketsByDim = [];
    for (let i = 0; i < DIMENSIONS.length; i += 1) {
      const keys = extractBucketKeys(breakdowns[DIMENSIONS[i]], DIMENSION_KEYS[i]);
      if (keys === null) return null;
      bucketsByDim.push(keys);
    }
    return {
      failed: counts.failed,
      total: counts.total,
      decimal,
      rules,
      bucketsByDim,
    };
  } catch {
    return null;
  }
}

function isValidLogsUrl(logsUrl) {
  if (typeof logsUrl !== 'string' || logsUrl.length > 1024 || !LOGS_URL_RE.test(logsUrl)) return false;
  try {
    const parsed = new URL(logsUrl);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return false;
    if (parsed.hostname === '' || /\/api\/+(?:v[0-9]+\/+)?webhooks(?:\/|$)/i.test(parsed.pathname)) return false;
    return true;
  } catch {
    return false;
  }
}

function isValidWindowLabel(label) {
  if (typeof label !== 'string') return false;
  const match = WINDOW_LABEL_RE.exec(label);
  if (match === null) return false;
  const [, start, end] = match;
  const from = Date.parse(start);
  const to = Date.parse(end);
  return from < to && new Date(from).toISOString() === start && new Date(to).toISOString() === end;
}

function extractContext(context) {
  try {
    if (!isRecord(context)) return null;
    const logsUrl = context.logsUrl;
    const windowLabel = context.windowLabel;
    if (!isValidLogsUrl(logsUrl)) return null;
    if (!isValidWindowLabel(windowLabel)) return null;
    return { logsUrl, windowLabel };
  } catch {
    return null;
  }
}

function truncateTo(text, max) {
  if (text.length <= max) return text;
  let end = max - 1;
  // Never split a surrogate pair: a high surrogate left at the cut would
  // become a lone surrogate a strict receiver can reject, silently
  // dropping the breach alert.
  if (end > 0) {
    const code = text.charCodeAt(end - 1);
    if (code >= 0xD800 && code <= 0xDBFF) end -= 1;
  }
  return text.slice(0, end) + '…';
}

function renderList(items, shown, itemCap, valueCap) {
  const head = items.slice(0, shown).map((item) => truncateTo(item, itemCap));
  if (items.length > shown) head.push(`+${items.length - shown} more`);
  const joined = head.join('\n');
  return truncateTo(joined.length === 0 ? '(none)' : joined, valueCap);
}

function field(name, value) {
  return {
    name: truncateTo(name, FIELD_NAME_MAX),
    value: truncateTo(value, FIELD_VALUE_MAX),
  };
}

function buildPayload(data, contextData, caps) {
  const rational = `${data.failed}/${data.total}`;
  const decimal = truncateTo(data.decimal, caps.decimal);
  const content = truncateTo(
    `Staging API error-rate BREACH: ${rational} failed (${decimal})`,
    CONTENT_MAX,
  );
  const fields = [
    field('Status', 'breach'),
    field('Window', truncateTo(contextData.windowLabel, caps.label)),
    field('Error rate', `${rational} failed (${decimal})`),
    field('Breached rules', renderList(data.rules, caps.rules, caps.ruleLength, FIELD_VALUE_MAX)),
    field('Logs', truncateTo(contextData.logsUrl, caps.logs)),
  ];
  for (let i = 0; i < DIMENSIONS.length; i += 1) {
    fields.push(field(
      DIMENSION_TITLES[i],
      renderList(data.bucketsByDim[i], caps.buckets, caps.keyLength, FIELD_VALUE_MAX),
    ));
  }
  return {
    content,
    embeds: [{ title: truncateTo('Staging API error-rate alert', TITLE_MAX), fields }],
  };
}

export function renderVerdictAlert(verdict, context) {
  try {
    const data = extractVerdict(verdict);
    if (data === null) return null;
    const contextData = extractContext(context);
    if (contextData === null) return null;
    const caps = { ...FULL_CAPS };
    let payload = buildPayload(data, contextData, caps);
    for (let i = 0; i < CAP_SCHEDULE.length && JSON.stringify(payload).length > PAYLOAD_MAX; i += 1) {
      Object.assign(caps, CAP_SCHEDULE[i]);
      payload = buildPayload(data, contextData, caps);
    }
    if (JSON.stringify(payload).length > PAYLOAD_MAX) {
      payload = buildPayload(data, contextData, MINIMAL_CAPS);
    }
    return payload;
  } catch {
    return null;
  }
}
