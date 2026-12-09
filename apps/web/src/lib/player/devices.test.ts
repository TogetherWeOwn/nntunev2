import { expect, test } from 'vitest';
import type { MemberDevice } from '../api/client.js';
import { activeDevice, describeDevice, nameDevices, positionAfter } from './devices.js';

// A report's age is what ranks players; `seen_ago_ms` only says the player is still syncing.
const row = (device_id: string, state_ago_ms: number, paused: boolean | null, label = 'Chrome on Linux'): MemberDevice => ({
	device_id, label, kind: 'desktop', is_self: false, seen_ago_ms: 0,
	state: paused === null ? null : { track_id: 'track', position_ms: 10_000, paused, volume: 80, state_ago_ms }
});

test('browsers describe themselves in plain words without anything personal', () => {
	const chromeLinux = 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/150.0.0.0 Safari/537.36';
	const safariPhone = 'Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Mobile/15E148 Safari/604.1';
	const macSafari = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Safari/605.1.15';
	const androidTablet = 'Mozilla/5.0 (Linux; Android 15; Pad) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/150.0.0.0 Safari/537.36';
	expect(describeDevice(chromeLinux)).toEqual({ label: 'Chrome on Linux', kind: 'desktop' });
	expect(describeDevice(safariPhone)).toEqual({ label: 'Safari on iPhone', kind: 'phone' });
	expect(describeDevice(macSafari)).toEqual({ label: 'Safari on Mac', kind: 'desktop' });
	// iPadOS reports a Mac; only the touch screen says otherwise.
	expect(describeDevice(macSafari, 5)).toEqual({ label: 'Safari on iPad', kind: 'tablet' });
	expect(describeDevice(androidTablet)).toEqual({ label: 'Chrome on Android', kind: 'tablet' });
	expect(describeDevice('')).toEqual({ label: 'Browser', kind: 'desktop' });
});

test('the active player is the freshest state report among those playing', () => {
	expect(activeDevice([row('a', 5000, false), row('b', 1000, false), row('c', 100, true), row('d', 50, null)])?.device_id).toBe('b');
	expect(activeDevice([row('a', 5000, true)])).toBeUndefined();
});

test('players that share a label are told apart in a stable order', () => {
	const named = nameDevices([row('z', 0, true), row('a', 0, true), row('m', 0, true, 'Safari on iPhone')]);
	expect(named.map(({ device_id, label }) => [device_id, label])).toEqual([
		['z', 'Chrome on Linux (2)'], ['a', 'Chrome on Linux'], ['m', 'Safari on iPhone']]);
});

test('a playing report moves on with the time since it was read, a paused one stays put', () => {
	expect(positionAfter(row('a', 2000, false), 1000)).toBe(13_000);
	expect(positionAfter(row('a', 2000, false), 1000, 12_000)).toBe(12_000);
	expect(positionAfter(row('a', 2000, true), 1000)).toBe(10_000);
});
