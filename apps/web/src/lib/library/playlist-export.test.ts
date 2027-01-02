import { expect, it } from 'vitest';
import type { ImportChoice, ImportPreviewRow } from '../api/playlist-client.js';
import { confirmationRows, confirmedRows, lookups, nameKey, parsePlaylistExport, previewRows, rowPicks, sourceOf, type ExportRow } from './playlist-export.js';

const song = (title: string, album: string, uri: string) =>
	({ track: { trackName: title, artistName: 'Quartet', albumName: album, trackUri: `fixture:track:${uri}` }, episode: null, localTrack: null, addedDate: '2026-01-02' });
const FILE = JSON.stringify({
	playlists: [{
		name: 'Road', lastModifiedDate: '2026-01-03', description: null, numberOfFollowers: 0,
		items: [
			song('Tide', 'Night', 'a'), song('Dawn', 'Early', 'clean'), song('Lost', 'Gone', 'b'), song('Dawn', 'Early', 'explicit'),
			{ track: null, episode: { episodeName: 'Talk', showName: 'Show', episodeUri: 'fixture:episode:e' }, localTrack: null },
			song('Tide', 'Night', 'a'), song('Shore', 'Night', 'c')
		]
	}]
});
const choice = (track_mbid: string, release_mbid: string): ImportChoice => ({
	track_mbid, release_mbid, title: 'x', artist: 'Quartet', album: 'x', year: 2001, duration_ms: null, track_count: 2, disc_count: 1, country: null, available: true
});

it('keeps every row of an exported playlist in place and decides only what the catalogue settles', async () => {
	const [road] = parsePlaylistExport(FILE)!;
	expect(road!.rows.map((row) => [row.kind, row.names.title])).toEqual([
		['song', 'Tide'], ['song', 'Dawn'], ['song', 'Lost'], ['song', 'Dawn'], ['episode', 'Talk'], ['song', 'Tide'], ['song', 'Shore']
	]);
	expect(lookups(road!.rows).map((names) => names.title)).toEqual(['Tide', 'Dawn', 'Lost', 'Shore']);
	const answers = new Map<string, ImportPreviewRow>([
		[nameKey(road!.rows[0]!.names), { match: 'matched', choices: [choice('tide', 'night')] }],
		// The catalogue knows one Dawn on Early, but the file has a clean and an explicit cut.
		[nameKey(road!.rows[1]!.names), { match: 'matched', choices: [choice('dawn', 'early')] }],
		[nameKey(road!.rows[2]!.names), { match: 'not_found', choices: [] }],
		[nameKey(road!.rows[6]!.names), { match: 'uncertain', choices: [choice('shore', 'night'), { ...choice('shore', 'remaster'), place: { medium_no: 1, track_no: 3 } }] }]
	]);
	const entries = previewRows(road!.rows, answers);
	expect(entries.map(({ match, repeatOf }) => [match, repeatOf])).toEqual([
		['matched', null], ['uncertain', null], ['not_found', null], ['uncertain', null], ['not_found', null], ['matched', 0], ['uncertain', null]
	]);
	const picked = new Map(entries.flatMap(({ row, match }, i) => (row.kind === 'song' ? [[i, match === 'matched' ? 0 : null]] : [])));
	picked.set(6, 1);
	expect(confirmedRows(entries, picked)).toEqual([
		{ track_mbid: 'tide', release_mbid: 'night' },
		{ title: 'Dawn', artist: 'Quartet', album: 'Early' },
		{ title: 'Lost', artist: 'Quartet', album: 'Gone' },
		{ title: 'Dawn', artist: 'Quartet', album: 'Early' },
		{ title: 'Talk', artist: 'Show', album: '' },
		{ track_mbid: 'tide', release_mbid: 'night' },
		{ track_mbid: 'shore', release_mbid: 'remaster', place: { medium_no: 1, track_no: 3 } }
	]);
	expect(await sourceOf(road!)).toBe(await sourceOf(parsePlaylistExport(FILE)![0]!));
	expect(await sourceOf(road!)).not.toBe(await sourceOf({ ...road!, rows: road!.rows.slice(1) }));
	expect(parsePlaylistExport('{"items": []}')).toBeNull();
	expect(parsePlaylistExport('not json')).toBeNull();
});

it('keeps replay keys stable when a local item precedes a song or stands alone', async () => {
	const local = { localTrack: { trackName: 'Home' } };
	const read = (items: unknown[]) => parsePlaylistExport(JSON.stringify({ playlists: [{ name: 'Road', items }] }))![0]!;
	expect(await sourceOf(read([local, song('Tide', 'Night', 'a')]))).toBe('8149d9afd337d6f1101f4e532843e991f8221693de8c3f1c85b0613abd3428a7');
	expect(await sourceOf(read([local]))).toBe('920e7ff847afe6790ebd24fc0444f1eb1abcedac2392ecb539f9b15210c5e6ec');
});

it('keeps each repeat row’s own pick or clearing, and fills an untouched repeat only with the same choice', () => {
	const at = (track_no: number, release = 'reprise'): ImportChoice => ({ ...choice('creek', release), place: { medium_no: 1, track_no } });
	const creek = (album: string): ExportRow => ({ kind: 'song', uri: 'fixture:track:creek', names: { title: 'Creek', artist: 'Duo', album } });
	// Rows of one URI; each album answers with its own choices, in its own order.
	const preview = (albums: string[], answers: Record<string, ImportChoice[]>) =>
		previewRows(albums.map(creek), new Map(Object.entries(answers).map(([album, choices]) => [nameKey(creek(album).names), { match: 'uncertain', choices }])));
	// Each step is what a member does to one row's select: a choice by its index, or '' for "Not sure".
	const confirm = (entries: ReturnType<typeof preview>, steps: [number, string][]) => {
		const chosen = new Map<number, number | null>();
		for (const [row, value] of steps) chosen.set(row, value === '' ? null : Number(value));
		return confirmedRows(entries, rowPicks(entries, chosen)).map((row) => ('place' in row && row.place ? `${row.release_mbid}@${row.place.track_no}` : 'names'));
	};
	const twice = preview(['Reprise', 'Reprise'], { Reprise: [at(1), at(3)] });
	expect(confirm(twice, [])).toEqual(['names', 'names']);
	expect(confirm(twice, [[0, '0']])).toEqual(['reprise@1', 'reprise@1']);
	expect(confirm(twice, [[0, '0'], [1, '1']])).toEqual(['reprise@1', 'reprise@3']);
	expect(confirm(twice, [[0, '0'], [1, '1'], [0, '1'], [0, '0']])).toEqual(['reprise@1', 'reprise@3']);
	expect(confirm(twice, [[0, '0'], [1, ''], [0, ''], [0, '1']])).toEqual(['reprise@3', 'names']);
	expect(confirm(twice, [[1, '1'], [0, '0']])).toEqual(['reprise@1', 'reprise@3']);
	// A third repeat follows its first row, not the second.
	const thrice = preview(['Reprise', 'Reprise', 'Reprise'], { Reprise: [at(1), at(3)] });
	expect(confirm(thrice, [[1, '1'], [0, '0']])).toEqual(['reprise@1', 'reprise@3', 'reprise@1']);
	// The same URI under another album offers other choices: nothing is copied by position.
	const mixed = preview(['Reprise', 'Small Hours'], { Reprise: [at(1), at(3)], 'Small Hours': [at(1, 'twin'), at(1, 'real')] });
	expect(confirm(mixed, [[0, '0']])).toEqual(['reprise@1', 'names']);
	// The same choices in another order: the repeat takes the same song, release and place, not the same index.
	const reordered = preview(['Reprise', 'Reprise Edition'], { Reprise: [at(1), at(3)], 'Reprise Edition': [at(3), at(1)] });
	expect(confirm(reordered, [[0, '0']])).toEqual(['reprise@1', 'reprise@1']);
	expect(confirm(reordered, [[0, '1']])).toEqual(['reprise@3', 'reprise@3']);
});

it('refuses a partial import when a row between two songs cannot be read', () => {
	const track = song('Tide', 'Night', 'a');
	for (const unreadable of [null, {}, { track: {} }]) {
		const file = { playlists: [{ name: 'Road', items: [track, unreadable, track] }] };
		expect(parsePlaylistExport(JSON.stringify(file))).toBeNull();
	}
});

it('requires a choice when different source songs converge after catalogue normalization', () => {
	const items = [song('Dawn', 'Early', 'a'), song('DAWN', 'Early', 'b')];
	const { rows } = parsePlaylistExport(JSON.stringify({ playlists: [{ name: 'Mix', items }] }))![0]!;
	const answers = new Map<string, ImportPreviewRow>(rows.map(({ names }) =>
		[nameKey(names), { match: 'matched', choices: [choice('dawn', 'early')] }]));
	const entries = previewRows(rows, answers);
	expect(entries.map((entry) => entry.match)).toEqual(['uncertain', 'uncertain']);
	expect(confirmedRows(entries, rowPicks(entries, new Map([[0, 0]])))).toEqual([
		{ track_mbid: 'dawn', release_mbid: 'early' }, rows[1]!.names
	]);
});

it('looks up names of up to 300 characters and keeps a longer one in its place without a song', () => {
	const at = 'x'.repeat(300), emoji = `${'x'.repeat(299)}🎧`, unlinked = { track: { trackName: `${at}b`, artistName: 'Quartet', albumName: 'Night' } };
	const items = [song(at, 'Night', 'a'), song(emoji, 'Night', 'b'), song(`${at}a`, 'Night', 'c'), unlinked, unlinked, song(`${emoji}🎧`, 'Night', 'd'), song('Tide', `${at}a`, 'e'), song('Tide', 'Night', 'f')];
	const { rows } = parsePlaylistExport(JSON.stringify({ playlists: [{ name: 'Long', items }] }))![0]!;
	const asked = lookups(rows);
	expect(asked.map(({ title }) => title)).toEqual([at, emoji, 'Tide']);
	// Every name asked about is found, so a cut name would come back as a song.
	const entries = previewRows(rows, new Map(asked.map((names, n) => [nameKey(names), { match: 'matched', choices: [choice(`song${n}`, 'night')] }])));
	expect(entries.map(({ match, repeatOf }) => [match, repeatOf])).toEqual([
		['matched', null], ['matched', null], ['not_found', null], ['not_found', null], ['not_found', 3], ['not_found', null], ['not_found', null], ['matched', null]
	]);
	expect(confirmedRows(entries, rowPicks(entries, new Map())).map((row) => ('track_mbid' in row ? row.track_mbid : row))).toEqual([
		'song0', 'song1', ...[at, at, at, emoji].map((title) => ({ title, artist: 'Quartet', album: 'Night' })),
		{ title: 'Tide', artist: 'Quartet', album: at }, 'song2'
	]);
});

it('replaces the half of an emoji that a file cut through', () => {
	const [list] = parsePlaylistExport(JSON.stringify({ playlists: [{ name: 'Road \ud83c', items: [song('Tide \ud83c', 'Night', 'a')] }] }))!;
	expect([list!.name, list!.rows[0]!.names.title]).toEqual(['Road \ufffd', 'Tide \ufffd']);
});

const unmatchedList = (label: string) => previewRows(Array<ExportRow>(5000).fill({
	kind: 'song', uri: null, names: { title: label, artist: label, album: label }
}), new Map());

it('fits 5000 unmatched rows with three 150-character labels into a confirmation', () => {
	const rows = confirmationRows(unmatchedList('a'.repeat(150)), new Map(), { source: 'a'.repeat(64), name: 'List', preview: 'receipt' });
	expect(rows).toHaveLength(5000);
	expect(new TextEncoder().encode(JSON.stringify({ source: 'a'.repeat(64), name: 'List', rows, preview: 'receipt' })).length).toBeLessThan(2 ** 21);
});

it('rejects confirmations still over the byte limit after shortening multibyte labels', () => {
	expect(confirmationRows(unmatchedList('🎧'.repeat(150)), new Map(), { source: 'a', name: 'List', preview: 'receipt' })).toBeNull();
});
