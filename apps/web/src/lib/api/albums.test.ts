import { describe, expect, it } from 'vitest';
import { ApiClient, ApiError } from './client.js';
import {
	albumGuidance, assignFiles, claimDoubt, completeAlbum, completeFailure, identifyAlbum, isReleaseId, judgeClaims, publishedMessage,
	rankEditions, requestNote, taggedReleases, trackFailure, uploadTrack, type AlbumFile, type Identified, type ListedRelease
} from './albums.js';

const RELEASE = '0f2b8e5c-1c2d-4e3f-9a8b-7c6d5e4f3a21';
const CLEAN = '0f2b8e5c-1c2d-4e3f-9a8b-7c6d5e4f3a22';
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
	it('puts the file bytes as audio/flac at the chosen position and accepts only the held reply for it', async () => {
		const file = new Blob([new Uint8Array([1, 2, 3])]);
		const at = { disc: 1, track: 3 };
		const { api, calls } = client(200, { release: RELEASE, disc: 1, track: 3, state: 'held' });
		await expect(uploadTrack(api, RELEASE, at, file, signal())).resolves.toEqual({ release: RELEASE, disc: 1, track: 3, state: 'held' });
		expect(calls[0].url).toBe(`https://api.example.com/v1/admin/albums/${RELEASE}/tracks/1/3`);
		expect(calls[0].init).toMatchObject({ method: 'PUT', body: file });
		expect(new Headers(calls[0].init.headers).get('content-type')).toBe('audio/flac');
		for (const body of [{ release: RELEASE, disc: 1, track: 3, state: 'pending' }, { release: 'other', disc: 1, track: 3, state: 'held' },
			{ release: RELEASE, disc: '1', track: 3, state: 'held' }, { release: RELEASE, disc: 2, track: 3, state: 'held' }]) {
			await expect(uploadTrack(client(200, body).api, RELEASE, at, file, signal())).rejects.toMatchObject({ code: 'request_failed' });
		}
		await expect(uploadTrack(api, RELEASE.toUpperCase(), at, file, signal())).rejects.toThrow(TypeError);
	});

	it('posts only the decoded audio of each file and reads back candidates per file', async () => {
		const declared = { sha256: '0'.repeat(63) + '1', sample_rate: 44100, bits: 16, channels: 2, samples: 88200 };
		const listed = { release: RELEASE, title: 'Night Edition', artist: 'Night Quartet', year: 2024, barcode: '00000000000017',
			tracks: [{ disc: 1, track: 1, title: 'Opening', recording: CLEAN, length_ms: 2000, original: true, isrcs: ['QZA0X2500001'] }] };
		const reply = { files: [[{ release: RELEASE, disc: 1, track: 1 }]], releases: [listed] };
		const { api, calls } = client(200, reply);
		await expect(identifyAlbum(api, [declared], [RELEASE], signal())).resolves.toEqual(reply);
		// A Worker that lists no barcode or ISRCs is still read.
		const older = { ...reply, releases: [{ release: RELEASE, title: 'Night Edition', artist: 'Night Quartet', year: 2024,
			tracks: [{ disc: 1, track: 1, title: 'Opening', recording: CLEAN, length_ms: 2000, original: true }] }] };
		await expect(identifyAlbum(client(200, older).api, [declared], [RELEASE], signal())).resolves.toEqual(older);
		expect(calls[0].url).toBe('https://api.example.com/v1/admin/albums/identify');
		expect(JSON.parse(String(calls[0].init.body))).toEqual({ files: [declared], releases: [RELEASE] });
		for (const bad of [{ ...reply, files: [] }, { ...reply, files: [[{ release: 'x', disc: 1, track: 1 }]] },
			{ ...reply, releases: [{ ...listed, tracks: [{ disc: 1, track: 1, title: 'Opening' }] }] }]) {
			await expect(identifyAlbum(client(200, bad).api, [declared], [], signal())).rejects.toMatchObject({ code: 'request_failed' });
		}
	});

	it('posts an empty completion and validates the reply', async () => {
		const reply = { release: RELEASE, tracks: 2, fulfilled: [{ id: 'abc', title: 'Night Edition' }, { id: 'def', title: 'Opening' }], open: [], reopened: [] };
		const { api, calls } = client(200, reply);
		const published = await completeAlbum(api, RELEASE, signal());
		expect(published).toEqual(reply);
		expect(calls[0].url).toBe(`https://api.example.com/v1/admin/albums/${RELEASE}/complete`);
		expect([calls[0].init.method, calls[0].init.body]).toEqual(['POST', undefined]);
		expect(publishedMessage(published)).toBe('The album is playable: 2 tracks. Fulfilled: Night Edition, Opening.');
		expect(publishedMessage({ ...published, tracks: 1, fulfilled: [] })).toBe('The album is playable: 1 track. No request is waiting for it.');
		expect(publishedMessage({ ...published, fulfilled: [], open: [{ id: 'abc', title: 'Night Edition' }] })).toBe(
			'The album is playable: 2 tracks. Still open: Night Edition. A request closes on its own once every edition its members chose is published and member requests are on.');
		// A delivery reopened by hand stays open whoever is served, so it gets no promise, and never says who reopened it.
		// The Worker lists it in `open` too, for pages that don't read `reopened`; one that doesn't reads the same.
		const [solo, night] = [{ id: 'ghi', title: 'Solo Sketches' }, { id: 'abc', title: 'Night Edition' }];
		for (const open of [[solo], []]) {
			expect(publishedMessage({ ...published, fulfilled: [], open, reopened: [solo] })).toBe(
				'The album is playable: 2 tracks. Reopened, so left open: Solo Sketches. Fulfil or decline it in the request queue.');
		}
		expect(publishedMessage({ ...published, fulfilled: [{ id: 'def', title: 'Opening' }], open: [{ id: 'jkl', title: 'Echo' }, solo, night],
			reopened: [solo, night] })).toBe('The album is playable: 2 tracks. Fulfilled: Opening. Still open: Echo. '
			+ 'A request closes on its own once every edition its members chose is published and member requests are on. '
			+ 'Reopened, so left open: Solo Sketches, Night Edition. Fulfil or decline them in the request queue.');
		for (const bad of [{ ...reply, open: undefined }, { ...reply, fulfilled: ['abc'] }, { ...reply, completed: ['abc'], fulfilled: undefined },
			{ ...reply, reopened: null }, { ...reply, reopened: [{ id: 'ghi' }] }, { ...reply, release: RELEASE.replace(/.$/, '0') }]) {
			await expect(completeAlbum(client(200, bad).api, RELEASE, signal())).rejects.toMatchObject({ code: 'request_failed' });
		}
	});

	it('reads an earlier Worker’s reply as published, promising nothing for what is still open', async () => {
		// Its reply doesn't name reopened requests, so any open one may be reopened by hand, which no rule serves.
		const earlier = { release: RELEASE, tracks: 5, fulfilled: [], open: [{ id: 'rq-album', title: 'Night Edition' }] };
		const published = await completeAlbum(client(200, earlier).api, RELEASE, signal());
		expect(published).toEqual(earlier);
		expect(publishedMessage(published)).toBe('The album is playable: 5 tracks. Still open: Night Edition.');
		expect(publishedMessage({ ...published, fulfilled: [{ id: 'rq-solo', title: 'Solo Sketches' }] })).toBe(
			'The album is playable: 5 tracks. Fulfilled: Solo Sketches. Still open: Night Edition.');
		expect(publishedMessage({ ...published, open: [] })).toBe('The album is playable: 5 tracks. No request is waiting for it.');
	});

	it('surfaces the 409 body so the page can say why', async () => {
		const error = await client(409, { code: 'conflict', message: 'x', reason: 'incomplete', missing: [{ disc: 1, track: 3 }] })
			.api.completeAlbum(RELEASE, signal()).catch((cause: unknown) => cause);
		expect(completeFailure(error).message).toBe('The album is incomplete. Missing: disc 1 track 3. Nothing was published.');
	});
});

describe('what an edition would do for the request', () => {
	const SONG = '0f2b8e5c-1c2d-4e3f-9a8b-7c6d5e4f3a31', GONE = '0f2b8e5c-1c2d-4e3f-9a8b-7c6d5e4f3a23';
	const at = (disc: number, track: number, recording = SONG) => ({ disc, track, title: 'Opening', recording, length_ms: 2000, original: true });
	const edition = (release: string, tracks = [at(1, 1), at(1, 2, CLEAN), at(2, 1)]): ListedRelease =>
		({ release, title: 'Night Edition', artist: 'Night Quartet', year: 2024, tracks });
	const choice = (release_mbid: string | null, place: [number, number] | null = null, published = false) => ({
		release_mbid, place: place && { medium_no: place[0], track_no: place[1] }, published, start_unconfirmed: false, edition: null
	});
	const request = (wanted: ReturnType<typeof choice>[], over = {}) => ({
		id: 'abc', kind: 'recording' as const, mbid: SONG, title: 'Opening', artist_name: null, status: 'open' as const, created_at: 1,
		resolved_at: null, supporters: 2, revision: 0, reopened: false, start_unconfirmed: false, wanted, ...over
	});
	const others = 'The request stays open until the other editions listed above are published too.';

	it.each([
		['both positions of one recording', [choice(RELEASE, [2, 1]), choice(RELEASE, [1, 1])],
			'The requested track is still wanted on this edition: disc 2 track 1, disc 1 track 1.'],
		['two editions', [choice(RELEASE, [2, 1]), choice(CLEAN, [1, 1])],
			`The requested track is still wanted on this edition: disc 2 track 1. ${others}`],
		['only another edition', [choice(CLEAN, [1, 1])],
			`This edition has the requested track, but everyone waiting chose another edition. ${others}`],
		['a choice stored without a position', [choice(RELEASE)],
			'The requested track is still wanted on this edition: any position (none recorded).'],
		['a choice of no edition', [choice(null), choice(GONE)],
			`This edition has the requested track. Nobody waiting chose it, but a member who chose no edition will get the track from it. ${others}`],
		['a position the track has left', [choice(RELEASE, [1, 2])],
			'The requested track is still wanted on this edition: disc 1 track 2. The track isn’t at disc 1 track 2 there now, so publishing it can’t complete that choice.'],
		['music that is already here', [choice(RELEASE, [1, 1], true), choice(CLEAN, [1, 1], true)],
			'What members chose on this edition is already published.'],
		['nobody', [], 'This edition has the requested track, but nobody is waiting for it.']
	])('says so when a song is wanted by %s', (_name, wanted, note) => {
		expect(requestNote(edition(RELEASE), request(wanted))).toBe(note);
	});

	it('says when an edition lost the track, the request is closed, or only the owner can close it', () => {
		const without = edition(RELEASE, [at(1, 1, CLEAN)]), wanted = [choice(RELEASE, [1, 1])];
		expect(requestNote(without, request(wanted))).toBe('This edition doesn’t have the requested track, though a member chose it here.');
		expect(requestNote(without, request([choice(CLEAN)]))).toBe(`This edition doesn’t have the requested track. ${others}`);
		expect(requestNote(edition(RELEASE), request([], { status: 'fulfilled' }))).toBe('The request is no longer open, so it isn’t waiting for this album.');
		const reopened = 'It was reopened by hand, so it stays open until you fulfil or decline it.';
		expect(requestNote(edition(RELEASE), request(wanted, { reopened: true }))).toBe(
			`The requested track is still wanted on this edition: disc 1 track 1. ${reopened}`);
		const album = { kind: 'release' as const, mbid: RELEASE };
		expect(requestNote(edition(RELEASE), request([], album))).toBe('This is the edition the request names.');
		expect(requestNote(edition(CLEAN), request([], { ...album, reopened: true }))).toBe(`This isn’t the edition the request names. ${reopened}`);
	});
});

describe('album messages', () => {
	it('accepts only lowercase UUID release ids', () => {
		expect([RELEASE, RELEASE.toUpperCase(), 'nope'].map(isReleaseId)).toEqual([true, false, false]);
	});

	it.each([
		[conflict('not_on_release'), 'This position is not on this release.', false],
		[conflict('unknown_release'), 'MusicBrainz has no tracklist for this release.', false],
		[conflict('audio_of_another_position', { position: { disc: 1, track: 2 }, other: { disc: 2, track: 1 } }),
			'This file’s audio is disc 2 track 1 of this release.', false],
		[conflict('not_the_reference'), 'This file’s audio is not the original for its position.', false],
		[conflict('no_reference'), 'No original is recorded for this position yet, so its files can’t be checked. Pin its master in the reference plan; the next run records it.', false],
		[conflict('position_taken', { position: { disc: 1, track: 3 } }), 'This position already plays another file, which is kept.', false],
		[conflict('imports_paused'), 'Album uploads are paused. Try again later.', false],
		[conflict('fulfilment_invalid_flac'), 'This file is damaged or not a valid FLAC.', false],
		[conflict('fulfilment_invalid_flac', { tags: 'unreadable' }), 'This file’s tags can’t be read, so it can’t be published as it is. '
			+ 'Keep this file unchanged: a tag editor can drop details it can’t read. Repair or remove the tags on a copy, then choose the copy.', false],
		[new ApiError(400, 'invalid_request', ''), 'This file could not be read as FLAC.', false],
		[new ApiError(413, 'payload_too_large', ''), 'This track is too large to upload.', false],
		[new ApiError(404, 'not_found', ''), 'Access was lost. Refresh this page to check access again.', true],
		[new ApiError(403, 'forbidden', ''), 'Access was lost. Refresh this page to check access again.', true],
		[new ApiError(401, 'reauth_required', ''), 'Sign out and sign in again, then reopen this page to upload.', true],
		[conflict('something_new'), 'Upload could not be confirmed. Publish again; held tracks are kept.', false],
		[new TypeError('network'), 'Upload could not be confirmed. Publish again; held tracks are kept.', false]
	])('explains an upload failure', (cause, message, lost) => {
		expect(trackFailure(cause, 'original')).toEqual({ message, lost });
	});

	it.each([
		['not_the_reference', 'This file’s audio is not the original for its position.'],
		['no_reference', 'No original is recorded for this position yet, so its files can’t be checked. Pin its master in the reference plan; the next run records it.'],
		['fulfilment_invalid_flac', 'This file is damaged or not a valid FLAC.']
	] as const)('names the audio’s problem, not the tags, when a file refused for its tags is %s here', (heard, message) => {
		expect(trackFailure(conflict('fulfilment_invalid_flac', { tags: 'unreadable' }), heard).message).toBe(message);
	});

	it('explains completion failures and caps a long missing list', () => {
		expect(completeFailure(new ApiError(404, 'not_found', '')).lost).toBe(true);
		expect(completeFailure(conflict('unknown_release')).message).toBe('MusicBrainz has no tracklist for this release.');
		expect(completeFailure(new ApiError(401, 'unauthorized', '')).lost).toBe(true);
		expect(completeFailure(new ApiError(500, 'request_failed', '')).lost).toBe(false);
		const missing = Array.from({ length: 22 }, (_, index) => ({ disc: 1, track: index + 1 }));
		const message = completeFailure(conflict('incomplete', { missing })).message;
		expect(message).toContain('disc 1 track 20, and 2 more.');
		expect(completeFailure(conflict('incomplete', { missing: [{ disc: 1 }] })).message).toBe('The album could not be published. Try again.');
		expect(completeFailure(conflict('incomplete', { missing: [], unproven: [{ disc: 2, track: 2 }] })).message)
			.toBe('The album is incomplete. Not the original: disc 2 track 2. Nothing was published.');
	});
});

describe('album identification', () => {
	// The explicit edition X and the clean edition C share every track but the opening.
	const X = RELEASE;
	const C = CLEAN;
	const track = (disc: number, n: number, title: string) => ({ disc, track: n, title, recording: X, length_ms: null, original: true, isrcs: [] });
	const edition = (release: string, title: string): ListedRelease => ({ release, title, artist: null, year: null, barcode: null,
		tracks: [track(1, 1, 'Opening'), track(1, 2, 'Echo'), track(2, 1, 'Echo')] });
	const on = (release: string, disc: number, n: number) => ({ release, disc, track: n });
	const file = (name: string, nominated: AlbumFile['nominated'], comments: AlbumFile['comments'] = []): AlbumFile => ({ name, comments, nominated });
	const identified = (files: AlbumFile[]): Identified => ({ files: files.map((f) => f.nominated), releases: [edition(X, 'X'), edition(C, 'C')] });
	const echoA = file('a.flac', [on(X, 1, 2), on(C, 1, 2)]);
	const echoB = file('b.flac', [on(X, 2, 1), on(C, 2, 1)]);

	it('chooses the edition whose originals hold the most files, and asks when two hold as many', () => {
		const whole = [file('o.flac', [on(X, 1, 1)]), echoA, echoB];
		expect(rankEditions(identified(whole))).toMatchObject({ chosen: X, ambiguous: false });
		expect(rankEditions(identified([echoA, echoB]))).toMatchObject({ chosen: undefined, ambiguous: true });
		expect(rankEditions(identified([echoA, echoB]), C)).toMatchObject({ chosen: C, ambiguous: true });
		expect(rankEditions(identified([file('x.flac', [])]), C)).toMatchObject({ chosen: C, ambiguous: false });
		// An edition no file is on is chosen only when the request names it, never because tags listed it.
		expect(rankEditions({ files: [[]], releases: [edition(C, 'C')] })).toMatchObject({ chosen: undefined, ambiguous: false });
	});

	it('counts each position once, so a copy of a file never decides the edition', () => {
		const [opening, clean] = [file('o.flac', [on(X, 1, 1)]), file('c.flac', [on(C, 1, 1)])];
		const copy = file('o copy.flac', opening.nominated);
		expect(rankEditions(identified([opening, clean, copy]))).toMatchObject({ chosen: undefined, ambiguous: true });
		expect(rankEditions(identified([opening, clean, copy])).ranked.map(({ matched }) => matched)).toEqual([1, 1]);
		// Audio an edition repeats: two copies fill both of its positions, one copy fills one.
		const repeated = [on(X, 1, 2), on(X, 2, 1), on(C, 1, 2)];
		expect(rankEditions(identified([file('1.flac', repeated), file('2.flac', repeated)]))).toMatchObject({ chosen: X, ambiguous: false });
		expect(rankEditions(identified([file('1.flac', repeated)]))).toMatchObject({ chosen: undefined, ambiguous: true });
	});

	it('guides by the selection on screen: asks only while a tie is open, then says whether the edition is ready', () => {
		const view = { heard: true, matched: true, blockers: 0, skipped: 0 };
		const TIE = 'These files match more than one edition equally.';
		expect(albumGuidance(view)).toBe(`${TIE} Choose the one you have.`);
		// A request's edition among the tied ones is selected for the owner, and the page says so instead of asking.
		expect(rankEditions(identified([echoA, echoB]), X)).toMatchObject({ chosen: X, ambiguous: true });
		expect(albumGuidance({ ...view, selected: 'request', blockers: 1 }))
			.toBe(`${TIE.slice(0, -1)}, so the one the request names is selected. Resolve what’s listed below before publishing.`);
		// Once the owner chooses or switches, the guidance follows the edition's readiness and never asks again.
		expect(albumGuidance({ ...view, selected: 'owner' })).toBe('Check the album below, then publish it.');
		expect(albumGuidance({ ...view, selected: 'owner', blockers: 2 })).toBe('Resolve what’s listed below before publishing.');
		expect(albumGuidance({ ...view, selected: 'files' })).toBe('Check the album below, then publish it.');
		// Unreadable, unmatched and skipped files stay reported, whatever is selected.
		const unreadable = 'None of these files is complete FLAC audio of 64 MiB or less, so none can be matched.';
		expect(albumGuidance({ ...view, heard: false, matched: false })).toBe(unreadable);
		expect(albumGuidance({ ...view, heard: false, matched: false, selected: 'files', blockers: 5 }))
			.toBe(`${unreadable} Resolve what’s listed below before publishing.`);
		expect(albumGuidance({ ...view, matched: false })).toBe('No recorded original matches these files, so they can’t be published.');
		expect(albumGuidance({ ...view, matched: false, selected: 'owner' })).toBe('No recorded original matches these files. Check the album below, then publish it.');
		expect(albumGuidance({ ...view, selected: 'owner', skipped: 1 })).toBe('Check the album below, then publish it. One file that isn’t FLAC was skipped.');
		expect(albumGuidance({ ...view, skipped: 3 })).toBe(`${TIE} Choose the one you have. 3 files that aren’t FLAC were skipped.`);
	});

	it('places each file by its audio, whatever its tags say, and each position once', () => {
		// Both Echo files tagged as disc 1 track 2: their audio still puts them on discs 1 and 2.
		const mistagged = [file('b.flac', echoB.nominated, [['DISCNUMBER', '1'], ['TRACKNUMBER', '2']]),
			file('a.flac', echoA.nominated, [['DISCNUMBER', '1'], ['TRACKNUMBER', '2']])];
		expect(assignFiles(mistagged, edition(X, 'X'))).toEqual({ '2-1': 0, '1-2': 1 });
		// A repeated recording with the same samples at two positions: tags break the tie, then each file takes one.
		const repeated = [on(X, 1, 2), on(X, 2, 1)];
		const twins = [file('one.flac', repeated, [['DISCNUMBER', '02'], ['TRACKNUMBER', `${'0'.repeat(4300)}1/2`]]), file('two.flac', repeated)];
		expect(assignFiles(twins, edition(X, 'X'))).toEqual({ '2-1': 0, '1-2': 1 });
		// Tags that disagree with each other, or don't read, name no position, so audio order decides.
		const doubtful: AlbumFile['comments'][] = [[['DISCNUMBER', '2'], ['DISCNUMBER', '1'], ['TRACKNUMBER', '1']], [['DISCNUMBER', '2'], ['TRACKNUMBER', '²']]];
		for (const tags of doubtful) {
			expect(assignFiles([file('one.flac', repeated, tags), file('two.flac', repeated)], edition(X, 'X'))).toEqual({ '1-2': 0, '2-1': 1 });
		}
		expect(assignFiles([file('bare.flac', [])], edition(X, 'X'))).toEqual({});
	});

	it('fills a track with a copy whose metadata reads whole, in either order, and never with other audio', () => {
		const damaged = file('2-01 Echo (damaged).flac', echoB.nominated, null);
		const readable = file('2-01 Echo.flac', echoB.nominated);
		expect(assignFiles([damaged, readable], edition(X, 'X'))).toEqual({ '2-1': 1 });
		expect(assignFiles([readable, damaged], edition(X, 'X'))).toEqual({ '2-1': 0 });
		// Copies that both read: the first fills the track, and the owner may choose the other.
		expect(assignFiles([readable, file('copy.flac', echoB.nominated)], edition(X, 'X'))).toEqual({ '2-1': 0 });
		// A damaged copy still fills its track when no other file has its audio, and gives way only to the same audio:
		// another take tagged as that track fills nothing.
		const otherTake = file('2-01 Echo (other take).flac', [], [['DISCNUMBER', '2'], ['TRACKNUMBER', '1']]);
		expect(assignFiles([otherTake, damaged], edition(X, 'X'))).toEqual({ '2-1': 1 });
		expect(assignFiles([damaged, otherTake], edition(X, 'X'))).toEqual({ '2-1': 0 });
		// The same audio at two positions: both copies are used, the readable one first.
		const repeated = [on(X, 1, 2), on(X, 2, 1)];
		expect(assignFiles([file('d.flac', repeated, null), file('r.flac', repeated)], edition(X, 'X'))).toEqual({ '1-2': 1, '2-1': 0 });
	});
});

describe('what a file’s tags claim about its position', () => {
	const [R1, R2, R3, R4] = ['1', '2', '3', '4'].map((n) => `d0000000-0000-4000-8000-00000000000${n}`);
	const listed = (disc: number, n: number, title: string, recording: string, isrcs: string[] = []) =>
		({ disc, track: n, title, recording, length_ms: null, original: true, isrcs });
	const night: ListedRelease = { release: RELEASE, title: 'Night Edition', artist: 'Night Quartet', year: null, barcode: '00000000000017',
		tracks: [listed(1, 1, 'Opening', R1), listed(1, 2, 'Echo', R2, ['QZA0X2500001']), listed(2, 1, 'Interlude', R3, ['QZA0X2500003'])] };
	const clean: ListedRelease = { release: CLEAN, title: 'Night Edition (Clean)', artist: 'Night Quartet', year: null, barcode: '00000000000024',
		tracks: [listed(1, 1, 'Opening (Clean)', R4)] };
	// The file placed at Night Edition's disc 1 track 2, Echo.
	const judged = (comments: [string, string][] | null) => judgeClaims(comments, night, night.tracks[1], [night, clean]);
	const verdicts = (comments: [string, string][]) => judged(comments)?.map(({ name, value, verdict }) => `${name}=${value} ${verdict}`);
	const doubt = (comments: [string, string][] | null) => claimDoubt(judged(comments));
	const nines = '9'.repeat(4301);

	it('keeps absent and agreeing claims quiet, and says when none can be read', () => {
		expect(judged([])).toEqual([]);
		expect(judged([['COMMENT', 'ripped by the owner'], ['DISCNUMBER', '  ']])).toEqual([]);
		const agreeing: [string, string][] = [['DISCNUMBER', '1'], ['TRACKNUMBER', '02/3'], ['MUSICBRAINZ_ALBUMID', RELEASE.toUpperCase()],
			['MUSICBRAINZ_TRACKID', R2], ['ALBUM', ' night   EDITION '], ['TITLE', 'Echo'], ['ARTIST', 'Night Quartet'], ['ISRC', 'qz-a0x-25-00001'],
			['BARCODE', '000000000017'], ['DISCNUMBER', `${'0'.repeat(4300)}1`]];
		expect(judged(agreeing)?.every(({ verdict }) => verdict === 'agrees')).toBe(true);
		expect(judged(agreeing)?.map(({ claim }) => claim)).toEqual(['disc', 'track', 'release_id', 'recording_id', 'album', 'title', 'artist', 'isrc',
			'barcode', 'disc']);
		expect(doubt(agreeing)).toBe('');
		expect(judged(null)).toBeNull();
		expect(doubt(null)).toBe('None of its tags can be read.');
	});

	it('judges every value on its own, in either order and through any alias', () => {
		expect(verdicts([['DISCNUMBER', '2'], ['DISCNUMBER', '1']])).toEqual(['DISCNUMBER=2 conflicts', 'DISCNUMBER=1 agrees']);
		expect(verdicts([['DISCNUMBER', '1'], ['DISCNUMBER', '2']])).toEqual(['DISCNUMBER=1 agrees', 'DISCNUMBER=2 conflicts']);
		for (const order of [[['DISCNUMBER', '2'], ['DISCNUMBER', '1']], [['DISCNUMBER', '1'], ['DISCNUMBER', '2']]] as [string, string][][]) {
			expect(doubt(order)).toBe('Its tags say otherwise: DISCNUMBER=2.');
		}
		expect(verdicts([['BARCODE', '000000000017'], ['UPC', '12345'], ['EAN', 'ABCDEFGHIJKL']]))
			.toEqual(['BARCODE=000000000017 agrees', 'UPC=12345 unreadable', 'EAN=ABCDEFGHIJKL unreadable']);
		expect(doubt([['UPC', '12345'], ['EAN', 'ABCDEFGHIJKL']])).toBe('Its tags can’t be read: UPC=12345, EAN=ABCDEFGHIJKL.');
		// A barcode or ISRC conflicts when it isn't this edition's or names another listed recording.
		expect(verdicts([['UPC', '000000000024'], ['EAN', '0000000000017'], ['BARCODE', '12345670'], ['ISRC', 'QZA0X2500003']]))
			.toEqual(['UPC=000000000024 conflicts', 'EAN=0000000000017 agrees', 'BARCODE=12345670 conflicts', 'ISRC=QZA0X2500003 conflicts']);
		// Text names another edition or another listed recording only when it fits none of this position's.
		expect(verdicts([['ALBUM', 'Night Edition (Clean)'], ['TITLE', 'Interlude']]))
			.toEqual(['ALBUM=Night Edition (Clean) conflicts', 'TITLE=Interlude conflicts']);
	});

	it('never counts a value the listing can’t compare as agreeing', () => {
		expect(verdicts([['ALBUM', 'No such album'], ['TITLE', 'No such recording'], ['ARTIST', 'No such artist'], ['ISRC', 'USXYZ2609999'],
			['MUSICBRAINZ_RELEASETRACKID', R2]])).toEqual(['ALBUM=No such album unverified', 'TITLE=No such recording unverified',
			'ARTIST=No such artist unverified', 'ISRC=USXYZ2609999 unverified', `MUSICBRAINZ_RELEASETRACKID=${R2} unverified`]);
		// An edition with no barcode listed: another edition's conflicts, any other can't be checked.
		const unlisted = { ...clean, barcode: null };
		expect(judgeClaims([['BARCODE', '000000000017'], ['BARCODE', '4006381333931']], unlisted, unlisted.tracks[0], [night, unlisted])
			?.map(({ verdict }) => verdict)).toEqual(['conflicts', 'unverified']);
		// A listing from a Worker without barcodes or ISRCs confirms neither.
		const older = { ...night, barcode: undefined, tracks: night.tracks.map((t) => ({ ...t, isrcs: undefined })) };
		expect(judgeClaims([['BARCODE', '000000000017'], ['ISRC', 'QZA0X2500001']], older, older.tracks[1], [older])
			?.map(({ verdict }) => verdict)).toEqual(['unverified', 'unverified']);
		// Repeated values ask the same in either order, beside the other kinds of doubt.
		const [known, unknown]: [string, string][] = [['ISRC', 'QZA0X2500001'], ['ISRC', 'USXYZ2609999']];
		for (const order of [[known, unknown], [unknown, known]]) {
			expect(doubt(order)).toBe('NNTune has nothing to check these against: ISRC=USXYZ2609999.');
		}
		expect(doubt([['ALBUM', 'No such album'], ['ISRC', 'XX'], ['DISCNUMBER', '2']]))
			.toBe('Its tags say otherwise: DISCNUMBER=2. Its tags can’t be read: ISRC=XX. NNTune has nothing to check these against: ALBUM=No such album.');
	});

	it('reads identifiers and positions as their kind, never as numbers', () => {
		expect(verdicts([['MUSICBRAINZ_ALBUMID', 'not-a-release-id'], ['MUSICBRAINZ_TRACKID', 'recording'], ['MUSICBRAINZ_RELEASETRACKID', 'track 1'],
			['ISRC', 'XX'], ['MUSICBRAINZ_ALBUMID', CLEAN], ['MUSICBRAINZ_TRACKID', R3]])).toEqual(['MUSICBRAINZ_ALBUMID=not-a-release-id unreadable',
			'MUSICBRAINZ_TRACKID=recording unreadable', 'MUSICBRAINZ_RELEASETRACKID=track 1 unreadable', 'ISRC=XX unreadable',
			`MUSICBRAINZ_ALBUMID=${CLEAN} conflicts`, `MUSICBRAINZ_TRACKID=${R3} conflicts`]);
		expect(verdicts([['DISCNUMBER', nines], ['TRACKNUMBER', `2/${nines}`], ['DISCNUMBER', '²'], ['TRACKNUMBER', '1.'], ['DISCNUMBER', 'one']]))
			.toEqual([`DISCNUMBER=${nines} conflicts`, `TRACKNUMBER=2/${nines} agrees`, 'DISCNUMBER=² unreadable', 'TRACKNUMBER=1. unreadable',
				'DISCNUMBER=one unreadable']);
		expect(doubt([['DISCNUMBER', nines], ['ISRC', 'XX']]))
			.toBe('Its tags say otherwise: DISCNUMBER=999999999999… (4301 characters). Its tags can’t be read: ISRC=XX.');
		expect(doubt([['MUSICBRAINZ_ALBUMID', CLEAN]])).toBe(`Its tags say otherwise: MUSICBRAINZ_ALBUMID=${CLEAN}.`);
		// Only release IDs that read are listed for the owner, and they choose nothing.
		expect(taggedReleases([['MUSICBRAINZ_ALBUMID', RELEASE.toUpperCase()], ['MUSICBRAINZ_ALBUMID', 'bad'], ['MUSICBRAINZ_ALBUMID', CLEAN]]))
			.toEqual([RELEASE, CLEAN]);
		expect(taggedReleases(null)).toEqual([]);
	});
});
