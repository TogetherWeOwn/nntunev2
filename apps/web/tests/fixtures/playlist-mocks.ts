import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import type { Page, Route } from '@playwright/test';
import { tracks } from './catalogue-mocks.js';

export interface FakePlaylist {
	id: string; name: string; description: string; is_public: boolean; folder_id: string | null;
	track_mbids: string[]; cover: boolean; version: number; updated_at: number; daylist?: string;
}
export interface FakeFolder { id: string; name: string }

const cover = fileURLToPath(new URL('./approved-design/fern.webp', import.meta.url));
/** The recordings a create or add names: `tracks` carries each song's edition, `track_mbids` none. */
const recordings = (body: Record<string, unknown>): string[] =>
	(body.tracks as { track_mbid: string }[] | undefined)?.map((song) => song.track_mbid) ?? (body.track_mbids as string[] | undefined) ?? [];

/** An in-memory stand-in for the member playlist routes: the same paths, bodies and refusals as the contract. */
export class PlaylistApi {
	playlists = new Map<string, FakePlaylist>();
	folders = new Map<string, FakeFolder>();
	/** Playlists other members made public, readable at `/v1/public-playlists/{id}`. */
	shared = new Map<string, FakePlaylist>();
	/** `METHOD /path` for every request, in order. */
	calls: string[] = [];
	imported: unknown[] = [];
	loseNextEnhanceReply = false;
	private enhanceBatches = new Set<string>();
	private enhanceTrackKeys = new Map<string, Map<string, string>>();
	private next = 1;
	private clock = 1_700_000_000;

	constructor(seed: { playlists?: Array<Partial<FakePlaylist> & { id: string; name: string }>; folders?: FakeFolder[]; shared?: Array<Partial<FakePlaylist> & { id: string; name: string }> } = {}) {
		for (const row of seed.playlists ?? []) this.playlists.set(row.id, this.fill(row));
		for (const row of seed.shared ?? []) this.shared.set(row.id, this.fill({ ...row, is_public: true }));
		for (const row of seed.folders ?? []) this.folders.set(row.id, row);
	}

	private fill(row: Partial<FakePlaylist> & { id: string; name: string }): FakePlaylist {
		return { description: '', is_public: false, folder_id: null, track_mbids: [], cover: false, version: 0, updated_at: this.clock++, ...row };
	}

	summary(row: FakePlaylist) {
		const { track_mbids, cover: has, version, ...rest } = row;
		return { ...rest, track_count: track_mbids.length, cover_url: has ? `/v1/playlist-covers/${row.id}/${version}` : null, cover_version: version };
	}

	detail = (row: FakePlaylist) => ({ ...this.summary(row), track_mbids: row.track_mbids });

	async handle(route: Route) {
		const request = route.request();
		const { pathname, searchParams } = new URL(request.url());
		const method = request.method();
		this.calls.push(`${method} ${pathname}`);
		const json = (body: unknown, status = 200) => route.fulfill({ status, json: body });
		const none = () => route.fulfill({ status: 204 });
		const missing = () => json({ code: 'not_found', message: 'Not found', retryable: false }, 404);
		const body = (request.headers()['content-type']?.includes('json') && request.postData() ? request.postDataJSON() : {}) as Record<string, any>;
		const segs = pathname.split('/').filter(Boolean);

		if (segs[1] === 'playlist-covers') return route.fulfill({ path: cover, contentType: 'image/webp' });
		if (segs[1] === 'public-playlists') {
			const row = this.shared.get(segs[2] ?? '');
			return row ? json(this.detail(row)) : missing();
		}
		if (segs[2] === 'playlist-folders') {
			const id = segs[3];
			if (method === 'POST') {
				const folder = { id: `f${this.next++}`, name: String(body.name) };
				this.folders.set(folder.id, folder);
				return json(folder, 201);
			}
			const folder = this.folders.get(id ?? '');
			if (!folder) return missing();
			if (method === 'PATCH') folder.name = String(body.name);
			else {
				this.folders.delete(folder.id);
				for (const row of this.playlists.values()) if (row.folder_id === folder.id) row.folder_id = null;
			}
			return none();
		}
		if (segs.length === 3) {
			if (method === 'GET') return json({ folders: [...this.folders.values()], playlists: [...this.playlists.values()].reverse().map((row) => this.summary(row)) });
			const daylist = searchParams.get('daylist') ?? undefined;
			const kept = daylist && [...this.playlists.values()].find((row) => row.daylist === daylist);
			if (kept) return json(this.summary(kept), 201);
			const row = this.fill({ id: `p${this.next++}`, name: String(body.name ?? 'My playlist'), description: body.description ?? '', folder_id: body.folder_id ?? null, track_mbids: [...new Set<string>(recordings(body))], daylist });
			this.playlists.set(row.id, row);
			return json(this.summary(row), 201);
		}
		if (segs[3] === 'import') {
			this.imported.push(body.playlists);
			for (const local of body.playlists as Array<{ local_id: string; name: string; track_mbids: string[] }>) {
				const id = `imported-${local.local_id}`;
				if (!this.playlists.has(id)) this.playlists.set(id, this.fill({ id, name: local.name, track_mbids: local.track_mbids }));
			}
			return json({ imported: body.playlists.length });
		}
		const row = this.playlists.get(segs[3] ?? '');
		if (!row) return missing();
		const rest = segs.slice(4);
		row.updated_at = this.clock++;
		if (!rest.length) {
			if (method === 'GET') return json(this.detail(row));
			if (method === 'DELETE') {
				this.playlists.delete(row.id);
				return none();
			}
			for (const key of ['name', 'description', 'is_public', 'folder_id'] as const) if (key in body) (row as any)[key] = body[key];
			return json(this.summary(row));
		}
		if (rest[0] === 'duplicate') {
			const copy = this.fill({ ...row, id: `p${this.next++}`, name: `${row.name} (copy)`, is_public: false, track_mbids: [...row.track_mbids], daylist: undefined });
			this.playlists.set(copy.id, copy);
			return json(this.summary(copy), 201);
		}
		if (rest[0] === 'tracks' && rest[1] === 'order') {
			const order = body.track_mbids as string[];
			if (order.length !== row.track_mbids.length || !order.every((mbid) => row.track_mbids.includes(mbid))) return json({ code: 'conflict', message: 'Not the same tracks', retryable: false }, 409);
			const from = searchParams.get('from');
			if (from && from !== createHash('sha256').update(row.track_mbids.join()).digest('hex')) return json({ code: 'conflict', message: 'the list has changed', retryable: false }, 409);
			row.track_mbids = order;
			return none();
		}
		if (rest[0] === 'tracks' && method === 'POST') {
			const incoming = [...new Set<string>(recordings(body))];
			if (typeof body.request_key === 'string') {
				const key = body.request_key.toLowerCase();
				const batchId = `${row.id}:${key}`;
				if (this.enhanceBatches.has(batchId)) {
					const keys = this.enhanceTrackKeys.get(row.id);
					return json({ ...this.detail(row), added_mbids: row.track_mbids.filter((mbid) => keys?.get(mbid) === key) });
				}
				const added = incoming.filter((mbid) => !row.track_mbids.includes(mbid));
				row.track_mbids.push(...added);
				this.enhanceBatches.add(batchId);
				let keys = this.enhanceTrackKeys.get(row.id);
				if (!keys) {
					keys = new Map();
					this.enhanceTrackKeys.set(row.id, keys);
				}
				for (const mbid of added) keys.set(mbid, key);
				if (this.loseNextEnhanceReply) {
					this.loseNextEnhanceReply = false;
					return route.abort('timedout');
				}
				return json({ ...this.detail(row), added_mbids: added });
			}
			row.track_mbids.push(...incoming.filter((mbid) => !row.track_mbids.includes(mbid)));
			return json(this.summary(row));
		}
		if (rest[0] === 'tracks' && method === 'DELETE' && !rest[1] && typeof body.request_key === 'string') {
			const key = body.request_key.toLowerCase();
			const keys = this.enhanceTrackKeys.get(row.id);
			if (keys) {
				row.track_mbids = row.track_mbids.filter((mbid) => keys.get(mbid) !== key);
				for (const [mbid, k] of keys) if (k === key) keys.delete(mbid);
			}
			return json(this.detail(row));
		}
		if (rest[0] === 'tracks') {
			row.track_mbids = row.track_mbids.filter((mbid) => mbid !== rest[1]);
			if (rest[1]) this.enhanceTrackKeys.get(row.id)?.delete(rest[1]);
			return none();
		}
		if (rest[0] === 'cover') {
			row.cover = method === 'PUT';
			row.version++;
			return json(this.detail(row));
		}
		if (rest[0] === 'recommendations') {
			const limit = Number(searchParams.get('limit') ?? 20);
			return json({ tracks: tracks.filter((track) => track.available && !row.track_mbids.includes(track.mbid)).slice(0, limit) });
		}
		return missing();
	}
}

/** Routes the member playlist API of `page` to `api` and returns it for assertions. */
export async function installPlaylistMocks(page: Page, api = new PlaylistApi()): Promise<PlaylistApi> {
	await page.route((url) => /^\/v1\/(me\/playlist|public-playlists|playlist-covers)/.test(url.pathname), (route) => api.handle(route));
	return api;
}
