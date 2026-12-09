import { expect, test } from 'vitest';
import { analyseHandover, levelDb, POLL_MS, silences, spreadDb, type Probe } from '../../../../../e2e/helpers/audio-probe.js';

const TONE_RMS = 0.1;
const WINDOW_MS = 21.3;

// Two uncorrelated tones of equal loudness, with gains for each, sampled the way the page probe does.
function handover(gains: (ms: number) => [number, number], { endsAt = 6000, startsAt = 6000, until = 9000 } = {}): Probe {
  const samples = [];
  for (let t = 1000; t < until; t += POLL_MS) {
    const [a, b] = gains(t);
    const rms = TONE_RMS * Math.sqrt(a * a + b * b);
    samples.push({ t, rms, peak: rms * Math.SQRT2 });
  }
  return {
    taps: 2, windowMs: WINDOW_MS, samples,
    events: [{ t: 1000, type: 'playing', src: 'a' }, { t: startsAt, type: 'playing', src: 'b' }, { t: endsAt, type: 'ended', src: 'a' }]
  };
}

const fade = (from: number, to: number, shape: (x: number) => [number, number]) => (ms: number): [number, number] =>
  shape(Math.min(1, Math.max(0, (ms - from) / (to - from))));
const equalPower = (x: number): [number, number] => [Math.cos((x * Math.PI) / 2), Math.sin((x * Math.PI) / 2)];
const linear = (x: number): [number, number] => [1 - x, x];

test('an equal-power crossfade of two equal tracks measures as no dip and no bump', () => {
  const result = analyseHandover(handover(fade(2000, 6000, equalPower), { startsAt: 2000 }), 'a', 'b');
  expect(result.overlapMs).toBe(4000);
  expect(result.gapMs).toBe(0);
  expect(result.minDb).toBeGreaterThan(-0.2);
  expect(result.maxDb).toBeLessThan(0.2);
  expect(result.steadyDb).toBeCloseTo(20 * Math.log10(TONE_RMS), 1);
});

test('a linear crossfade shows the 3 dB dip, and a blend without ramps shows the 3 dB bump', () => {
  const dip = analyseHandover(handover(fade(2000, 6000, linear), { startsAt: 2000 }), 'a', 'b');
  expect(dip.minDb).toBeLessThan(-2.5);
  const bump = analyseHandover(handover((ms) => [ms < 6000 ? 1 : 0, ms >= 2000 ? 1 : 0], { startsAt: 2000 }), 'a', 'b');
  expect(bump.maxDb).toBeGreaterThan(2.5);
});

test('a silent stretch between tracks is measured to within a polling window', () => {
  const gapped = handover((ms) => (ms < 6000 ? [1, 0] : ms < 6300 ? [0, 0] : [0, 1]), { endsAt: 6000, startsAt: 6300 });
  const { gapMs, overlapMs } = analyseHandover(gapped, 'a', 'b');
  expect(overlapMs).toBe(0);
  expect(Math.abs(gapMs - 300)).toBeLessThan(30);
  expect(analyseHandover(handover((ms) => (ms < 6000 ? [1, 0] : [0, 1])), 'a', 'b').gapMs).toBe(0);
});

test('quiet before the first track and after the last one is not a gap', () => {
  const probe = handover((ms) => (ms < 1500 || ms > 8500 ? [0, 0] : ms < 6000 ? [1, 0] : [0, 1]));
  expect(silences(probe, 1000, 9000)).toEqual([]);
});

test('loudness ignores silence, and a hand-over without its events or audio is refused', () => {
  const probe = handover((ms) => (ms < 3000 ? [0, 0] : [1, 0]));
  expect(levelDb(probe.samples, 1000, 9000)).toBeCloseTo(20 * Math.log10(TONE_RMS), 1);
  expect(spreadDb([-23.1, -16.4, -10])).toBeCloseTo(13.1, 5);
  expect(() => analyseHandover({ ...probe, events: [] }, 'a', 'b')).toThrow('No ended event');
  expect(() => analyseHandover(handover(() => [1, 0], { until: 6200 }), 'a', 'b')).toThrow('Not enough audio');
});
