import { id, obj, rows, text, track, type CatalogueTrack } from './client.js';
import type { Reader } from './client.js';

export const MIX_KINDS = ['daily', 'discover', 'release_radar', 'on_repeat', 'repeat_rewind', 'time_capsule'] as const;
export type MixKind = (typeof MIX_KINDS)[number];
/** One personal mix: `tracks` all play, `missing` are songs we could add on request. `period` is the day (the week for Discover and Release Radar) its songs were picked for. */
export type Mix = { id: string; kind: MixKind; period: string; title: string; subtitle: string; tracks: CatalogueTrack[]; missing: CatalogueTrack[] };
export type Mixes = { mixes: Mix[]; reason: 'no_history' | 'tailored_off' | null };

const MIX_ID = /^[a-z0-9][a-z0-9-]{0,39}$/;
const MAX_MIXES = 20;
const MAX_FOLLOW = 50;
const WEEKLY: readonly MixKind[] = ['discover', 'release_radar'];

/** Mixes without a playable song or with an odd id or kind are dropped; a body that is not a mix list throws. */
export function parseMixes(value: unknown): Mixes {
	const body = obj(value);
	if (!body || !Array.isArray(body.mixes)) throw new Error('Invalid mixes');
	const seen = new Set<string>();
	const day = text(body.generated_for) ?? '';
	const week = text(body.week) ?? day;
	const mixes = body.mixes.slice(0, MAX_MIXES).flatMap((entry): Mix[] => {
		const row = obj(entry);
		const title = row && text(row.title);
		const kind = MIX_KINDS.find((known) => known === row?.kind);
		if (!row || !title || !kind || typeof row.id !== 'string' || !MIX_ID.test(row.id) || seen.has(row.id)) return [];
		// The table keys rows by recording, so a repeated song would break it.
		const once = (list: CatalogueTrack[]) => list.filter((song, at) => list.findIndex((other) => other.mbid === song.mbid) === at);
		const tracks = once(rows(row.tracks, track).filter((song) => song.available));
		if (!tracks.length) return [];
		seen.add(row.id);
		const have = new Set(tracks.map((song) => song.mbid));
		const missing = once(rows(row.missing, track).filter((song) => !song.available && !have.has(song.mbid))).slice(0, 10);
		return [{ id: row.id, kind, period: WEEKLY.includes(kind) ? week : day, title, subtitle: text(row.subtitle) ?? '', tracks, missing }];
	});
	return { mixes, reason: body.reason === 'no_history' || body.reason === 'tailored_off' ? body.reason : null };
}

/** `follow` is the member's saved artists; the API uses it for this answer only and never stores it. */
export async function getMixes(client: Reader, follow: readonly string[], signal: AbortSignal) {
	const ids = [...new Set(follow.flatMap((mbid) => id(mbid) ?? []))].slice(0, MAX_FOLLOW);
	return parseMixes(await client.get(`/v1/me/mixes${ids.length ? `?follow=${ids.join(',')}` : ''}`, undefined, signal));
}
