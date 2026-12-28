import { expect, test, vi } from 'vitest';
import { currentTrack, insertTracks, type Track } from './queue.js';
import { initial, setup } from './fixtures/browserPlayback.js';

type Fixture = ReturnType<typeof setup>;
const addThird = ({ player, queue }: Fixture) => {
	queue.adoptCatalogueTracks(['third']);
	expect(player.replaceQueue(insertTracks(queue.snapshot, [{ id: 'third', title: 'third', artist: '', streamUrl: '' }]))).toBe(true);
};
const gone = () => Response.json({ code: 'not_found', message: 'Gone', retryable: false }, { status: 404 });
/** The API has no such song, and refuses a play that a later start has replaced. */
const refuse = ({ fetchFn }: Fixture, ...refused: string[]) => {
	const answer = fetchFn.getMockImplementation()!;
	fetchFn.mockImplementation(async (path, init) => {
		const { track_id, play_id } = JSON.parse(String(init?.body));
		return refused.includes(play_id ?? track_id) ? gone() : answer(path, init);
	});
};
const [one, two] = initial.tracks as [Track, Track];
const ids = ({ queue }: Fixture) => queue.snapshot.tracks.map(({ id }) => id);
const opened = ({ requests }: Fixture) => requests().filter(({ play_id }) => !play_id).map(({ track_id }) => track_id);

/** The first song has ended, and the second one's grant is on its way. */
async function betweenSongs(before?: (fixture: Fixture) => void) {
	const fixture = setup();
	await fixture.play(0);
	before?.(fixture);
	const grant = fixture.delayGrant();
	const first = fixture.media.audio as unknown as ReturnType<Fixture['attach']>;
	first.finish();
	first.paused = true;
	await grant.started;
	return { ...fixture, grant };
}

test('a sleep timer counts the song that ended once when the queue is edited before the next one opens', async () => {
	const fixture = await betweenSongs(({ media }) => media.sleepTimer.start({ kind: 'stop-after-tracks', count: 2 }, 'Sleep after 2 tracks'));
	addThird(fixture);
	fixture.grant.reply(undefined);
	await vi.waitFor(() => expect(currentTrack(fixture.queue.snapshot)?.id).toBe('second'));
	expect(opened(fixture)).toEqual(['first', 'second', 'second']);
	expect(fixture.media.sleepTimer.wouldStopAtEnd()).toBe(true);
	await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
});

test('an edit that leaves no next song stops as before, without another start', async () => {
	const fixture = await betweenSongs();
	expect(fixture.player.removeQueuedTrack(1)).toBe(true);
	fixture.grant.reply(undefined);
	await vi.waitFor(() => expect(fixture.player.queueAnnouncement.text).toBe('Playback stopped. Press Play to continue.'));
	expect(opened(fixture)).toEqual(['first', 'second']);
});

test('Pause after Next and an edit keeps the song that was playing, paused', async () => {
	const fixture = setup();
	await fixture.play(0);
	const grant = fixture.delayGrant();
	fixture.media.nextFromQueue();
	await grant.started;
	addThird(fixture);
	fixture.media.pauseCurrent();
	grant.reply(undefined);
	await new Promise((resolve) => setTimeout(resolve, 50));
	expect(opened(fixture)).toEqual(['first', 'second']);
	expect(currentTrack(fixture.queue.snapshot)?.id).toBe('first');
});

test('Play works after an edit at the end of a song brings up one that the API refuses', async () => {
	const fixture = await betweenSongs();
	addThird(fixture);
	expect(fixture.player.moveQueuedTrack(2, 1)).toBe(true);
	refuse(fixture, 'third', 'play-1');
	fixture.grant.reply(undefined);
	await vi.waitFor(() => expect(fixture.player.queueAnnouncement.text).toBe('Playback stopped. Press Play to continue.'));
	expect(opened(fixture)).toEqual(['first', 'second', 'third']);
	expect(fixture.player.selection.streamUrl).toBe('');
	await fixture.media.playCurrent();
	expect(currentTrack(fixture.queue.snapshot)?.id).toBe('first');
	expect(fixture.media.audio?.paused).toBe(false);
	expect(fixture.requests().some(({ play_id }) => play_id === 'play-1')).toBe(false);
});

test('Play works after a pick replaces the start that followed an edit, and the API refuses the pick', async () => {
	const fixture = await betweenSongs();
	addThird(fixture);
	const followed = fixture.delayGrant();
	fixture.grant.reply(undefined);
	await followed.started;
	refuse(fixture, 'third', 'play-1');
	fixture.player.playQueued(2);
	followed.reply(undefined);
	await vi.waitFor(() => expect(opened(fixture)).toEqual(['first', 'second', 'second', 'third']));
	await vi.waitFor(() => expect(fixture.media.preparing).toBe(false));
	await fixture.media.playCurrent();
	expect(currentTrack(fixture.queue.snapshot)?.id).toBe('first');
	expect(fixture.media.audio?.paused).toBe(false);
});

test('Previous and an edit stop the song as before when the API refuses the start that follows', async () => {
	const fixture = setup();
	await fixture.play(1);
	const grant = fixture.delayGrant();
	fixture.media.previousFromTransport();
	await grant.started;
	addThird(fixture);
	refuse(fixture, 'first', 'play-1');
	grant.reply(undefined);
	await vi.waitFor(() => expect(fixture.player.queueAnnouncement.text).toBe('Playback stopped. Press Play to continue.'));
	await fixture.media.playCurrent();
	expect(currentTrack(fixture.queue.snapshot)?.id).toBe('second');
	expect(fixture.media.audio?.paused).toBe(false);
});

/** The songs in `tracks`, with the one at `playing` playing and the start that `press` asks for on its way. */
async function opening(tracks: Track[], playing: number, press: (fixture: Fixture) => void) {
	const fixture = setup();
	fixture.player.replaceQueue({ tracks, currentIndex: 0 });
	fixture.player.playQueued(playing);
	await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
	const grant = fixture.delayGrant();
	press(fixture);
	await grant.started;
	return { ...fixture, answer: async () => {
		grant.reply(undefined);
		await vi.waitFor(() => expect(fixture.media.preparing).toBe(false));
		await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
	} };
}

// The library gives both places of a repeated song the same object, so nothing about the song itself tells them apart.
for (const [name, copy] of [['the same object', one], ['its own object', { ...one }]] as const) {
	test(`taking a picked repeat out of the queue cancels the pick (${name})`, async () => {
		const fixture = await opening([one, two, copy], 1, ({ player }) => player.playQueued(2));
		expect(fixture.player.removeQueuedTrack(2)).toBe(true);
		await fixture.answer();
		expect(fixture.queue.snapshot.currentIndex).toBe(1);
		expect(opened(fixture)).toEqual(['second', 'first']);
	});

	test(`a picked repeat starts in the place that it was moved to (${name})`, async () => {
		const fixture = await opening([one, two, copy], 1, ({ player }) => player.playQueued(2));
		expect(fixture.player.moveQueuedTrack(2, 0)).toBe(true);
		expect(ids(fixture)).toEqual(['first', 'first', 'second']);
		await fixture.answer();
		expect(fixture.queue.snapshot.currentIndex).toBe(0);
		expect(opened(fixture)).toEqual(['second', 'first', 'first']);
	});

	test(`Next goes on from the copy that plays when the other copy is moved before it (${name})`, async () => {
		const fixture = await opening([one, two, copy], 0, ({ media }) => media.nextFromQueue());
		expect(fixture.player.moveQueuedTrack(2, 0)).toBe(true);
		expect(ids(fixture)).toEqual(['first', 'first', 'second']);
		await fixture.answer();
		expect(fixture.queue.snapshot.currentIndex).toBe(2);
		expect(opened(fixture)).toEqual(['first', 'second', 'second']);
	});
}

test('taking out the song that ended does not skip the repeat that took its place', async () => {
	const fixture = setup();
	fixture.player.replaceQueue({ tracks: [one, one, two], currentIndex: 0 });
	fixture.player.playQueued(0);
	await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
	const grant = fixture.delayGrant();
	(fixture.media.audio as unknown as ReturnType<Fixture['attach']>).finish();
	await grant.started;
	expect(fixture.player.removeQueuedTrack(0)).toBe(true);
	grant.reply(undefined);
	await vi.waitFor(() => expect(fixture.player.queueAnnouncement.text).toBe('Playback stopped. Press Play to continue.'));
	expect(fixture.queue.snapshot.currentIndex).toBe(0);
	expect(opened(fixture)).toEqual(['first', 'first']);
	await fixture.media.playCurrent();
	expect(ids(fixture)).toEqual(['first', 'second']);
	expect(fixture.media.audio?.paused).toBe(false);
});
