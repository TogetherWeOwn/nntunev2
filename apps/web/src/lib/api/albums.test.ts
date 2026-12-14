import { describe, expect, it } from 'vitest';
import { ApiClient, ApiError } from './client.js';
import { completeAlbum, completeFailure, isReleaseId, publishedMessage, trackFailure, uploadTrack } from './albums.js';

const RELEASE = '0f2b8e5c-1c2d-4e3f-9a8b-7c6d5e4f3a21';
const owner = { generation: 'test', signal: new AbortController().signal, isCurrent: () => true, run: async <T,>(work: () => T) => work() };
const conflict = (reason: string, extra = {}) =>
	Object.assign(new ApiError(409, 'conflict', 'conflict'), { body: { code: 'conflict', reason, ...extra } });

function client(status: number, body: unknown) {
	const calls: { url: string; init: RequestInit }[] = [];
	const fetchFn = async (url: RequestInfo | URL, init?: RequestInit) => {
		calls.push({ url: String(url), init: init ?? {} });
		return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
	};
	return { api: new ApiClient({ baseUrl: 'https://api.example.com', fetchFn, session: { owner } }), calls };
}
const signal = () => new AbortController().signal;

describe('album upload client', () => {
	it('puts the file bytes as audio/flac and accepts only the held reply for this release', async () => {
		const file = new Blob([new Uint8Array([1, 2, 3])]);
		const { api, calls } = client(200, { release: RELEASE, disc: 1, track: 3, state: 'held' });
		await expect(uploadTrack(api, RELEASE, file, signal())).resolves.toEqual({ release: RELEASE, disc: 1, track: 3, state: 'held' });
		expect(calls[0].url).toBe(`https://api.example.com/v1/admin/albums/${RELEASE}/tracks`);
		expect(calls[0].init).toMatchObject({ method: 'PUT', body: file });
		expect(new Headers(calls[0].init.headers).get('content-type')).toBe('audio/flac');
		for (const body of [{ release: RELEASE, disc: 1, track: 3, state: 'pending' }, { release: 'other', disc: 1, track: 3, state: 'held' }, { release: RELEASE, disc: '1', track: 3, state: 'held' }]) {
			await expect(uploadTrack(client(200, body).api, RELEASE, file, signal())).rejects.toMatchObject({ code: 'request_failed' });
		}
		await expect(uploadTrack(api, RELEASE.toUpperCase(), file, signal())).rejects.toThrow(TypeError);
	});

	it('posts an empty completion and validates the reply', async () => {
		const { api, calls } = client(200, { release: RELEASE, tracks: 2, completed: ['abc', 'def'] });
		const published = await completeAlbum(api, RELEASE, signal());
		expect(published).toEqual({ release: RELEASE, tracks: 2, completed: ['abc', 'def'] });
		expect(calls[0].url).toBe(`https://api.example.com/v1/admin/albums/${RELEASE}/complete`);
		expect([calls[0].init.method, calls[0].init.body]).toEqual(['POST', undefined]);
		expect(publishedMessage(published)).toBe('Album published: 2 tracks. Completed requests: abc, def');
		expect(publishedMessage({ ...published, tracks: 1, completed: [] })).toBe('Album published: 1 track. No request was waiting for this album.');
		await expect(completeAlbum(client(200, { release: RELEASE, tracks: 2, completed: [1] }).api, RELEASE, signal()))
			.rejects.toMatchObject({ code: 'request_failed' });
	});

	it('surfaces the 409 body so the page can say why', async () => {
		const error = await client(409, { code: 'conflict', message: 'x', reason: 'incomplete', missing: [{ disc: 1, track: 3 }] })
			.api.completeAlbum(RELEASE, signal()).catch((cause: unknown) => cause);
		expect(completeFailure(error).message).toBe('The album is incomplete. Missing: disc 1 track 3. Nothing was published.');
	});
});

describe('album messages', () => {
	it('accepts only lowercase UUID release ids', () => {
		expect([RELEASE, RELEASE.toUpperCase(), 'nope'].map(isReleaseId)).toEqual([true, false, false]);
	});

	it.each([
		[conflict('wrong_edition'), 'This file is tagged for a different edition.', false],
		[conflict('not_on_release'), 'This file’s position or recording is not on this release.', false],
		[conflict('unknown_release'), 'MusicBrainz has no tracklist for this release ID.', false],
		[new ApiError(400, 'invalid_request', ''), 'Not a tagged FLAC file, or it changed during upload.', false],
		[new ApiError(413, 'payload_too_large', ''), 'This track is too large to upload.', false],
		[new ApiError(404, 'not_found', ''), 'Access was lost. Refresh this page to check access again.', true],
		[new ApiError(403, 'forbidden', ''), 'Access was lost. Refresh this page to check access again.', true],
		[conflict('something_new'), 'Upload could not be confirmed. Upload the album again; finished tracks are skipped.', false],
		[new TypeError('network'), 'Upload could not be confirmed. Upload the album again; finished tracks are skipped.', false]
	])('explains an upload failure', (cause, message, lost) => {
		expect(trackFailure(cause)).toEqual({ message, lost });
	});

	it('explains completion failures and caps a long missing list', () => {
		expect(completeFailure(new ApiError(404, 'not_found', '')).lost).toBe(true);
		expect(completeFailure(conflict('unknown_release')).message).toBe('MusicBrainz has no tracklist for this release ID.');
		expect(completeFailure(new ApiError(401, 'unauthorized', '')).lost).toBe(true);
		expect(completeFailure(new ApiError(500, 'request_failed', '')).lost).toBe(false);
		const missing = Array.from({ length: 22 }, (_, index) => ({ disc: 1, track: index + 1 }));
		const message = completeFailure(conflict('incomplete', { missing })).message;
		expect(message).toContain('disc 1 track 20, and 2 more.');
		expect(completeFailure(conflict('incomplete', { missing: [{ disc: 1 }] })).message).toBe('The album could not be published. Try again.');
	});
});
