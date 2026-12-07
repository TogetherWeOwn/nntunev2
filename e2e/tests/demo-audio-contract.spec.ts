import { test, expect } from '@playwright/test';
import {
  DEMO_MEDIA_BYTES,
  demoTrackSalt,
  expectedSyntheticBody,
  firstByteDifference,
} from '../helpers/demo-audio.js';

// The offline describe below pins the vendored synthetic-audio formula on
// every PR (via `npm run test:unit`). The demo route is member-only, so there
// is no sessionless live leg.

test.describe('vendored synthetic contract (offline, no staging)', () => {
  test('default body is a 256 KiB deterministic WAV', () => {
    const body = expectedSyntheticBody(null);
    expect(body.length).toBe(DEMO_MEDIA_BYTES);
    expect(body.toString('ascii', 0, 4)).toBe('RIFF');
    expect(body.toString('ascii', 8, 12)).toBe('WAVE');
    expect(body.toString('ascii', 12, 16)).toBe('fmt ');
    expect(body.toString('ascii', 36, 40)).toBe('data');
  });

  test('sample formula pins its constants, not just self-consistency', () => {
    const body = expectedSyntheticBody(null);
    // sample 0: (0 * 7919 + 13) % 65536 - 32768; sample 1 adds one 7919 step.
    expect(body.readInt16LE(44)).toBe(-32755);
    expect(body.readInt16LE(46)).toBe(-24836);
    // The default call and an explicit unknown track are the same stream.
    expect(expectedSyntheticBody('no-such-track').equals(body)).toBe(true);
  });

  test('salted tracks diverge at the first sample; unknown tracks do not', () => {
    const plain = expectedSyntheticBody(null);
    const salted = expectedSyntheticBody('second-signal');
    expect(salted.length).toBe(DEMO_MEDIA_BYTES);
    expect(salted.readInt16LE(44)).toBe(-32714);
    expect(firstByteDifference(salted, plain)).toBe(44);
    expect(firstByteDifference(expectedSyntheticBody('no-such-track'), plain)).toBeNull();
  });

  test('track salts match the app allowlist; prototype names stay default', () => {
    expect(demoTrackSalt(null)).toBe(0);
    expect(demoTrackSalt('nope')).toBe(0);
    expect(demoTrackSalt('constructor')).toBe(0);
    expect(demoTrackSalt('__proto__')).toBe(0);
    expect(demoTrackSalt('second-signal')).toBe(41);
    // Every vendored salt is pinned, or a typo in the helper passes silently:
    // sample 0 with salt 97 is (0 * 7919 + 13 + 97) % 65536 - 32768.
    expect(demoTrackSalt('third-light')).toBe(97);
    expect(expectedSyntheticBody('third-light').readInt16LE(44)).toBe(-32658);
  });
});
