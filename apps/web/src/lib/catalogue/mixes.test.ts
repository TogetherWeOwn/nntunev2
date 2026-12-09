import { describe, expect, it, vi } from 'vitest';
import { getMixes, parseMixes, type Mix } from './mixes-client.js';
import { homeMixes, mixCovers, mixGroups, mixPlaylistId, mixSavedItem, mixTint } from './mixes.js';

const id = (n: number) => `${String(n).padStart(8, '0')}-0000-4000-8000-000000000000`;
const song = (n: number, extra: object = {}) => ({ mbid: id(n), title: `Song ${n}`, artist: 'Artist', release_mbid: id(n % 5 + 1), available: true, track_id: id(n + 20), ...extra });
const mix = (key: string, kind = 'daily', extra: object = {}) => ({ id: key, kind, title: `Mix ${key}`, subtitle: 'A and more', tracks: [1, 2, 3].map((n) => song(n)), missing: [], ...extra });

describe('parseMixes', () => {
	it('keeps good mixes and drops bad ones without hiding the rest', () => {
		const parsed = parseMixes({
			generated_for: '2026-12-09', reason: null,
			mixes: [
				mix('daily-1'),
				mix('daily-1'),
				mix('Not An Id'),
				mix('weird', 'surprise'),
				mix('empty', 'discover', { tracks: [] }),
				mix('untitled', 'discover', { title: ' ' }),
				null,
				mix('discover', 'discover', {
					tracks: [song(1), song(1), song(2, { available: false }), { mbid: 'nope', title: 'Bad', available: true }, song(3)],
					missing: [song(1, { available: false }), song(4, { available: false }), song(4, { available: false }), song(5, { available: true })]
				})
			]
		});
		expect(parsed.mixes.map((row) => row.id)).toEqual(['daily-1', 'discover']);
		const discover = parsed.mixes[1]!;
		expect(discover.tracks.map((row) => row.mbid)).toEqual([id(1), id(3)]);
		expect(discover.tracks[0]!.track_id).toBe(id(21));
		expect(discover.missing.map((row) => row.mbid)).toEqual([id(4)]);
		expect(parsed.reason).toBeNull();
	});

	it('reads the no_history reason and rejects bodies that are not a mix list', () => {
		expect(parseMixes({ mixes: [], reason: 'no_history' })).toEqual({ mixes: [], reason: 'no_history' });
		expect(parseMixes({ mixes: [], reason: 'mystery' }).reason).toBeNull();
		for (const body of [null, 'x', [], {}, { mixes: 'x' }]) expect(() => parseMixes(body)).toThrow('Invalid mixes');
	});
});

describe('getMixes', () => {
	it('sends only valid, distinct saved artists, at most 50', async () => {
		const get = vi.fn(async () => ({ mixes: [] }));
		const many = Array.from({ length: 60 }, (_, n) => id(n + 100));
		await getMixes({ get } as never, [id(1).toUpperCase(), id(1), 'nope', ...many], new AbortController().signal);
		const path = (get.mock.calls[0] as unknown as [string])[0];
		const sent = new URL(path, 'https://x.test').searchParams.get('follow')!.split(',');
		expect(path.startsWith('/v1/me/mixes?follow=')).toBe(true);
		expect(sent).toHaveLength(50);
		expect(sent[0]).toBe(id(1));
		await getMixes({ get } as never, [], new AbortController().signal);
		expect((get.mock.calls[1] as unknown as [string])[0]).toBe('/v1/me/mixes');
	});
});

const parsedMix = (key: string, kind = 'daily', extra: object = {}): Mix => parseMixes({ generated_for: '2026-12-09', week: '2026-W50', mixes: [mix(key, kind, extra)] }).mixes[0]!;

describe('mix helpers', () => {
	it('groups Daily Mixes first and picks a varied Home shelf of at most six', () => {
		const all = [...[1, 2, 3, 4, 5, 6].map((n) => parsedMix(`daily-${n}`)), ...['discover', 'release-radar'].map((key, n) => parsedMix(key, ['discover', 'release_radar'][n]))];
		expect(mixGroups(all)).toMatchObject({ daily: { length: 6 }, more: { length: 2 } });
		expect(homeMixes(all).map((row) => row.id)).toEqual(['daily-1', 'daily-2', 'daily-3', 'discover', 'release-radar', 'daily-4']);
		expect(homeMixes(all.slice(0, 2))).toHaveLength(2);
	});

	it('gives the same tint to the same mix and keeps it between accent shades', () => {
		expect(mixTint('daily-1')).toEqual(mixTint('daily-1'));
		for (const key of ['daily-1', 'daily-2', 'discover', 'time-capsule']) {
			const { angle, strength } = mixTint(key);
			expect(angle % 45).toBe(0);
			expect(strength).toBeGreaterThanOrEqual(55);
			expect(strength).toBeLessThanOrEqual(85);
		}
		expect(new Set(['daily-1', 'daily-2', 'daily-3', 'daily-4', 'discover', 'on-repeat'].map((key) => JSON.stringify(mixTint(key)))).size).toBeGreaterThan(2);
	});

	it('covers a mix with its first four different album covers', () => {
		const tracks = [1, 2, 3, 4, 5, 6, 7].map((n) => song(n, { release_mbid: id(n % 6 + 1), art_url: `/v1/releases/${id(n % 6 + 1)}/art` }));
		const covers = mixCovers(parsedMix('daily-1', 'daily', { tracks }));
		// Tracks 1..7 cycle through releases 2, 3, 4, 5, 6, 1, 2.
		expect(covers).toEqual([2, 3, 4, 5].map((n) => `/v1/art/release/${id(n)}/250`));
		expect(mixCovers(parsedMix('daily-1', 'daily', { tracks: [song(1, { release_mbid: null })] }))).toEqual([]);
	});

	it('gives a mix a new saved id each day, and Discover and Release Radar one per week', () => {
		const idOn = (key: string, kind: string, day: string, week: string) =>
			mixPlaylistId(parseMixes({ generated_for: day, week, mixes: [mix(key, kind)] }).mixes[0]!);
		expect(idOn('daily-1', 'daily', '2026-12-09', '2026-W50')).not.toBe(idOn('daily-1', 'daily', '2026-12-10', '2026-W50'));
		expect(idOn('discover', 'discover', '2026-12-09', '2026-W50')).toBe(idOn('discover', 'discover', '2026-12-11', '2026-W50'));
		expect(idOn('discover', 'discover', '2026-12-09', '2026-W50')).not.toBe(idOn('discover', 'discover', '2026-12-14', '2026-W51'));
	});

	it('saves a mix as one stable playlist of its playable recordings', () => {
		const picked = parsedMix('daily-2', 'daily', { title: 'Daily Mix 2', tracks: [1, 2, 3].map((n) => song(n, { release_mbid: id(1), art_url: `/v1/releases/${id(1)}/art` })) });
		expect(mixPlaylistId(picked)).toMatch(/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/);
		expect(mixPlaylistId(picked)).toBe(mixPlaylistId({ id: 'daily-2', period: '2026-12-09' }));
		expect(mixPlaylistId(picked)).not.toBe(mixPlaylistId({ id: 'daily-3', period: '2026-12-09' }));
		expect(mixSavedItem(picked)).toEqual({
			kind: 'playlist', id: mixPlaylistId(picked), title: 'Daily Mix 2', subtitle: 'Made for you',
			artPath: `/v1/art/release/${id(1)}/250`, trackIds: [id(1), id(2), id(3)]
		});
		expect(mixSavedItem(picked)).toEqual(mixSavedItem(picked));
	});
});
