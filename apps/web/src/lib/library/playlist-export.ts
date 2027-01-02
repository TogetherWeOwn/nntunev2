import type { ExportNames, ImportChoice, ImportPreviewRow, ImportRow } from '../api/playlist-client.js';

/** The most rows one imported playlist can hold, as the API allows. */
export const MAX_IMPORT_ROWS = 5000;
/** The longest name the API looks up, in characters. */
const MAX_LOOKUP_NAME = 300;

/** One row of an exported playlist. Only a song is matched to the catalogue; an episode or a local file keeps its place unmatched. */
export type ExportRow = { kind: 'song' | 'episode' | 'local'; uri: string | null; names: ExportNames };
export type ExportPlaylist = { name: string; rows: ExportRow[] };

const record = (value: unknown): Record<string, unknown> | null =>
	typeof value === 'object' && value !== null && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
/** A file can cut a name through an emoji, and the API refuses the half left behind. */
const field = (value: unknown) => (typeof value === 'string' ? value.trim().toWellFormed() : '');

function row(value: unknown): ExportRow | null {
	const item = record(value);
	const track = record(item?.track), episode = record(item?.episode), local = item?.localTrack;
	if (track) {
		const names = { title: field(track.trackName), artist: field(track.artistName), album: field(track.albumName) };
		return { kind: 'song', uri: field(track.trackUri) || null, names };
	}
	if (episode) return { kind: 'episode', uri: field(episode.episodeUri) || null, names: { title: field(episode.episodeName), artist: field(episode.showName), album: '' } };
	if (local) {
		const named = record(local);
		const title = named ? field(named.trackName) : field(local);
		return { kind: 'local', uri: null, names: { title, artist: named ? field(named.artistName) : '', album: named ? field(named.albumName) : '' } };
	}
	return null;
}

/**
 * Read named playlists and their ordered items from an account data export (`Playlist1.json`).
 * Null when the text is not such a file.
 */
export function parsePlaylistExport(text: string): ExportPlaylist[] | null {
	let body: unknown;
	try {
		body = JSON.parse(text);
	} catch {
		return null;
	}
	const playlists = record(body)?.playlists;
	if (!Array.isArray(playlists)) return null;
	const result: ExportPlaylist[] = [];
	for (const value of playlists) {
		const list = record(value), items = list?.items;
		if (!list || !Array.isArray(items)) return null;
		const rows: ExportRow[] = [];
		for (const item of items) {
			const entry = row(item);
			if (!entry?.names.title) return null;
			rows.push(entry);
		}
		result.push({ name: field(list.name), rows });
	}
	return result;
}

export const nameKey = ({ title, artist, album }: ExportNames) => JSON.stringify([title, artist, album]);
/** Rows the file marks as one song share a decision; a song without a URI is known only by its names. */
export const songKey = (row: ExportRow) => row.uri ?? nameKey(row.names);

/** Whether the API can look a song up. A longer name is never cut to fit, because the cut one could find another song. */
export const canLookUp = ({ title, artist, album }: ExportNames) => [title, artist, album].every((name) => [...name].length <= MAX_LOOKUP_NAME);

/** The distinct songs to look up, in file order. */
export function lookups(rows: readonly ExportRow[]): ExportNames[] {
	const seen = new Map<string, ExportNames>();
	for (const row of rows) if (row.kind === 'song' && row.names.title && canLookUp(row.names)) seen.set(nameKey(row.names), row.names);
	return [...seen.values()];
}

/** Identifies the file's playlist, so confirming it again finds the playlist it already made. */
export async function sourceOf(playlist: ExportPlaylist): Promise<string> {
	// Keep the source namespace from the export’s URIs so retries find the same saved playlist.
	const scheme = playlist.rows.find((row) => row.uri)?.uri?.match(/^([a-z][a-z0-9+.-]*):/i)?.[1];
	const format = scheme ? `${scheme}-playlist1` : 'playlist1';
	const shape = JSON.stringify([format, playlist.name, playlist.rows.map(({ kind, uri, names }) => [kind, uri, names.title, names.artist, names.album])]);
	const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(shape));
	return [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

export type PreviewEntry = { row: ExportRow; match: ImportPreviewRow['match']; choices: ImportChoice[]; repeatOf: number | null };

/**
 * Each row with its catalogue answer. A match the file contradicts is uncertain: when two songs the file tells apart
 * (a clean and an explicit cut) share their names, the catalogue cannot say which edition is which.
 */
export function previewRows(rows: readonly ExportRow[], answers: ReadonlyMap<string, ImportPreviewRow>): PreviewEntry[] {
	const uris = new Map<string, Set<string>>();
	// The catalogue normalizes spelling. Compare its proposed identities, not the file's raw names.
	const target = (choice: ImportChoice) =>
		JSON.stringify([choice.track_mbid, choice.release_mbid, choice.place?.medium_no, choice.place?.track_no]);
	for (const row of rows) {
		if (row.kind !== 'song' || !row.uri) continue;
		for (const choice of answers.get(nameKey(row.names))?.choices ?? []) {
			const key = target(choice);
			uris.set(key, (uris.get(key) ?? new Set()).add(row.uri));
		}
	}
	const first = new Map<string, number>();
	return rows.map((row, index) => {
		const answer = row.kind === 'song' ? answers.get(nameKey(row.names)) : undefined;
		const twins = answer?.choices.some((choice) => (uris.get(target(choice))?.size ?? 0) > 1);
		const match = !answer ? 'not_found' : answer.match === 'matched' && twins ? 'uncertain' : answer.match;
		const key = row.kind === 'song' ? songKey(row) : `${index}`;
		const repeatOf = first.get(key) ?? null;
		if (repeatOf === null) first.set(key, index);
		return { row, match, choices: answer?.choices ?? [], repeatOf };
	});
}

/** A row's pick: the index of one of its choices, or null to keep the row without a song. */
export type Pick = number | null;

const sameChoice = (a: ImportChoice, b: ImportChoice) =>
	a.track_mbid === b.track_mbid && a.release_mbid === b.release_mbid && a.place?.medium_no === b.place?.medium_no && a.place?.track_no === b.place?.track_no;

/**
 * Keep each row's explicit choice or clearing. An untouched repeat inherits its first row's choice only
 * if offered here too, or its clearing if both lists match. Otherwise use this row's single match.
 */
export function rowPicks(entries: readonly PreviewEntry[], chosen: ReadonlyMap<number, Pick>): Map<number, Pick> {
	const picks = new Map<number, Pick>();
	entries.forEach(({ row, match, choices, repeatOf }, i) => {
		if (row.kind !== 'song') return;
		const own: Pick = match === 'matched' ? 0 : null;
		if (chosen.has(i) || repeatOf === null) return void picks.set(i, chosen.has(i) ? chosen.get(i)! : own);
		const first = entries[repeatOf]!, held = first.choices[picks.get(repeatOf) ?? -1];
		const alike = first.choices.length === choices.length && first.choices.every((option, n) => sameChoice(option, choices[n]!));
		const same = held ? choices.findIndex((option) => sameChoice(option, held)) : -1;
		picks.set(i, same >= 0 ? same : !held && alike ? null : own);
	});
	return picks;
}

/** The rows to confirm, each with its own pick by row number: a chosen edition and place, else the names from the file. */
export function confirmedRows(entries: readonly PreviewEntry[], picked: ReadonlyMap<number, number | null>, limit = MAX_LOOKUP_NAME): ImportRow[] {
	const label = (name: string) => [...name.trim().replace(/\p{Cc}/gu, '')].slice(0, limit).join('');
	return entries.map(({ row, choices }, index) => {
		const choice = row.kind === 'song' ? choices[picked.get(index) ?? -1] : undefined;
		if (choice) return { track_mbid: choice.track_mbid, release_mbid: choice.release_mbid, ...(choice.place && { place: choice.place }) };
		const { title, artist, album } = row.names;
		return { title: label(title) || (row.kind === 'episode' ? 'Podcast episode' : 'Untitled song'), artist: label(artist), album: label(album) };
	});
}

// Keep full server-length labels when possible. At 120 ASCII characters per label,
// even 5000 unmatched rows fit. Escaping and multibyte text still require a byte check.
export function confirmationRows(entries: readonly PreviewEntry[], picked: ReadonlyMap<number, Pick>,
	metadata: { source: string; name: string; preview: string }): ImportRow[] | null {
	for (const limit of [MAX_LOOKUP_NAME, 120]) {
		const rows = confirmedRows(entries, picked, limit);
		if (new TextEncoder().encode(JSON.stringify({ ...metadata, rows })).byteLength <= 2 * 1024 * 1024) return rows;
	}
	return null;
}
