export interface ProbeSample { t: number; rms: number; peak: number }
export interface ProbeEvent { t: number; type: 'playing' | 'pause' | 'ended'; src: string }
export interface Probe { taps: number; windowMs: number; samples: ProbeSample[]; events: ProbeEvent[] }
export interface Silence { startT: number; ms: number }
export interface Handover {
  /** Longest silence around the hand-over, 0 when there is none. */
  gapMs: number;
  /** How long the two tracks were both playing; 0 for a plain hand-over. */
  overlapMs: number;
  steadyDb: number;
  /** Lowest and highest smoothed level around the hand-over, relative to the steady level. */
  minDb: number;
  maxDb: number;
  peak: number;
}

export const POLL_MS = 10;
export const SILENCE_DB = -60;
export const SMOOTH_MS = 120;
const FLOOR_DB = -120;

const toDb = (power: number) => (power > 1e-12 ? 10 * Math.log10(power) : FLOOR_DB);
const power = (sample: ProbeSample) => sample.rms * sample.rms;
const inside = (samples: readonly ProbeSample[], from: number, to: number) => samples.filter(({ t }) => t >= from && t <= to);
const mean = (values: readonly number[]) => values.reduce((sum, value) => sum + value, 0) / values.length;

/** Level of the audible samples between two times, in dBFS RMS. */
export function levelDb(samples: readonly ProbeSample[], from: number, to: number, floorDb = SILENCE_DB) {
  const audible = inside(samples, from, to).filter((sample) => toDb(power(sample)) > floorDb);
  return audible.length ? toDb(mean(audible.map(power))) : FLOOR_DB;
}

/** Silences with sound on both sides, so the quiet before the first and after the last track never counts. */
export function silences(probe: Probe, from: number, to: number, floorDb = SILENCE_DB, minMs = 25): Silence[] {
  const samples = inside(probe.samples, from, to);
  const quiet = (sample: ProbeSample) => toDb(power(sample)) <= floorDb;
  const found: Silence[] = [];
  let i = samples.findIndex((sample) => !quiet(sample));
  while (i >= 0 && i < samples.length) {
    if (!quiet(samples[i]!)) { i++; continue; }
    let end = i;
    while (end + 1 < samples.length && quiet(samples[end + 1]!)) end++;
    const ms = samples[end]!.t - samples[i]!.t + POLL_MS + probe.windowMs;
    if (end + 1 < samples.length && ms >= minMs) found.push({ startT: samples[i]!.t, ms });
    i = end + 1;
  }
  return found;
}

function smoothed(samples: readonly ProbeSample[], windowMs: number) {
  const origin = samples[0]?.t ?? 0;
  return samples.filter(({ t }) => t - origin >= windowMs).map((sample) => ({
    t: sample.t,
    db: toDb(mean(samples.filter(({ t }) => t > sample.t - windowMs && t <= sample.t).map(power)))
  }));
}

function eventTime(probe: Probe, type: ProbeEvent['type'], src: string) {
  const event = probe.events.find((entry) => entry.type === type && entry.src === src);
  if (!event) throw new Error(`No ${type} event was recorded for the expected source`);
  return event.t;
}

/**
 * Judges the change from one source to the next from the output samples and the media events.
 * The steady level is the mean of what played just before and just after, so two tracks of equal
 * loudness make `minDb` and `maxDb` read as the dip and the bump of the blend itself.
 */
export function analyseHandover(probe: Probe, outgoing: string, incoming: string, steadyMs = 1200): Handover {
  const ended = eventTime(probe, 'ended', outgoing);
  const started = eventTime(probe, 'playing', incoming);
  const first = Math.min(ended, started), last = Math.max(ended, started);
  const steady = [[first - 300 - steadyMs, first - 300], [last + 300, last + 300 + steadyMs]]
    .map(([from, to]) => inside(probe.samples, from!, to!).map(power));
  if (steady.some((values) => values.length < steadyMs / POLL_MS / 4)) throw new Error('Not enough audio around the hand-over to measure');
  const steadyPower = mean(steady.map(mean));
  const span = inside(probe.samples, first - 150, last + 150);
  const series = smoothed(inside(probe.samples, first - 150 - SMOOTH_MS, last + 150), SMOOTH_MS)
    .filter(({ t }) => t >= first - 150).map(({ db }) => db - toDb(steadyPower));
  return {
    gapMs: Math.max(0, ...silences(probe, first - 1000, last + 1000).map(({ ms }) => ms)),
    overlapMs: Math.max(0, ended - started),
    steadyDb: toDb(steadyPower),
    minDb: Math.min(...series),
    maxDb: Math.max(...series),
    peak: Math.max(0, ...span.map(({ peak }) => peak))
  };
}

export const spreadDb = (levels: readonly number[]) => Math.max(...levels) - Math.min(...levels);
