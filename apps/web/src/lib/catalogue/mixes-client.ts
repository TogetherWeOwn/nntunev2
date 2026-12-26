import type { ListenerOwner, Owned } from '../listener/ownership.js';
import { id, obj, rows, text, track, type CatalogueTrack } from './client.js';

export const MIX_KINDS = ['daily', 'discover', 'release_radar', 'on_repeat', 'repeat_rewind', 'time_capsule'] as const;
export type MixKind = (typeof MIX_KINDS)[number];
export type Mix<T extends CatalogueTrack = CatalogueTrack> = {
	id: string; kind: MixKind; period: string; title: string; subtitle: string; tracks: T[]; missing: T[];
};
export type Mixes<T extends CatalogueTrack = CatalogueTrack> = { mixes: Mix<T>[]; reason: 'no_history' | 'tailored_off' | null };
export type OwnedMix = Mix<Owned<CatalogueTrack>>;
export type OwnedMixes = Mixes<Owned<CatalogueTrack>>;

const MIX_ID = /^[a-z0-9][a-z0-9-]{0,39}$/;
const MAX_MIXES = 20;
const MAX_FOLLOW = 50;
const WEEKLY: readonly MixKind[] = ['discover', 'release_radar'];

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

export async function getMixes(owner: ListenerOwner, follow: readonly string[], signal: AbortSignal): Promise<OwnedMixes> {
	const ids = [...new Set(follow.flatMap((mbid) => id(mbid) ?? []))].slice(0, MAX_FOLLOW);
	const parsed = parseMixes(await owner.api.get(`/v1/me/mixes${ids.length ? `?follow=${ids.join(',')}` : ''}`, undefined, signal));
	return {
		...parsed,
		mixes: parsed.mixes.map((mix) => ({
			...mix,
			tracks: owner.ownAll(mix.tracks),
			missing: owner.ownAll(mix.missing)
		}))
	};
}
