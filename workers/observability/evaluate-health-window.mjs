const SCHEMA_VERSION = 1;
const EXPECTED_SERVICE = 'api';
const EXPECTED_ENVIRONMENT = 'staging';
const RED_FOR_MS_MIN = 1;
const RED_FOR_MS_MAX = 3600000;
const MIN_SAMPLES_MIN = 1;
const MIN_SAMPLES_MAX = 100000;

function isRecord(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function readPolicy(policy) {
  try {
    if (!isRecord(policy)) return null;
    const service = policy.service;
    const environment = policy.environment;
    const redForMs = policy.red_for_ms;
    const minSamples = policy.min_samples;
    if (service !== EXPECTED_SERVICE) return null;
    if (environment !== EXPECTED_ENVIRONMENT) return null;
    if (
      typeof redForMs !== 'number'
      || !Number.isInteger(redForMs)
      || redForMs < RED_FOR_MS_MIN
      || redForMs > RED_FOR_MS_MAX
    ) {
      return null;
    }
    if (
      typeof minSamples !== 'number'
      || !Number.isInteger(minSamples)
      || minSamples < MIN_SAMPLES_MIN
      || minSamples > MIN_SAMPLES_MAX
    ) {
      return null;
    }
    return {
      service, environment, redForMs, minSamples,
    };
  } catch {
    return null;
  }
}

function classifySample(entry) {
  try {
    if (!isRecord(entry)) return null;
    const t = entry.t;
    const ok = entry.ok;
    if (typeof t !== 'number' || !Number.isInteger(t) || t < 0) return null;
    if (typeof ok !== 'boolean') return null;
    return { t, ok };
  } catch {
    return null;
  }
}

function compareSamples(a, b) {
  if (a.t < b.t) return -1;
  if (a.t > b.t) return 1;
  if (a.index < b.index) return -1;
  if (a.index > b.index) return 1;
  return 0;
}

export function evaluateHealthWindow(samples, policy) {
  try {
    const validated = readPolicy(policy);
    if (validated === null) return null;
    if (!Array.isArray(samples)) return null;
    const service = validated.service;
    const environment = validated.environment;
    const redForMs = validated.redForMs;
    const minSamples = validated.minSamples;

    let valid = 0;
    let red = 0;
    let malformed = 0;
    const segments = [];
    let current = [];
    for (let i = 0; i < samples.length; i += 1) {
      const sample = classifySample(samples[i]);
      if (sample === null) {
        malformed += 1;
        if (current.length > 0) {
          segments.push(current);
          current = [];
        }
        continue;
      }
      valid += 1;
      if (!sample.ok) red += 1;
      current.push({ t: sample.t, ok: sample.ok, index: i });
    }
    if (current.length > 0) {
      segments.push(current);
    }

    let longest = 0;
    for (let s = 0; s < segments.length; s += 1) {
      const segment = segments[s];
      segment.sort(compareSamples);
      let inRun = false;
      let runFirst = 0;
      for (let i = 0; i < segment.length; i += 1) {
        if (segment[i].ok) {
          inRun = false;
          continue;
        }
        if (!inRun) {
          inRun = true;
          runFirst = segment[i].t;
          continue;
        }
        const span = segment[i].t - runFirst;
        if (span > longest) longest = span;
      }
    }

    const evaluated = valid >= minSamples;
    const inBreach = evaluated && longest >= redForMs;
    return {
      schema_version: SCHEMA_VERSION,
      service,
      environment,
      verdict: !evaluated ? 'unknown' : (inBreach ? 'breach' : 'ok'),
      reason: !evaluated ? 'insufficient_data' : (inBreach ? 'breach' : 'healthy'),
      counts: { valid, red, malformed },
      longest_red_span_ms: longest,
      red_for_ms: redForMs,
    };
  } catch {
    return null;
  }
}
