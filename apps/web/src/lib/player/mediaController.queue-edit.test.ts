import { createTestListener } from '../listener/testing.js';
import { expect, test, vi } from 'vitest';
import { currentTrack, insertTracks, shuffleUpcoming, type Track } from './queue.js';
import { initial, setup } from './fixtures/browserPlayback.js';
import { playQueue } from '../catalogue/play.js';

type Fixture = ReturnType<typeof setup>;
const { owner: musicOwner } = createTestListener();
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
const three: Track = { ...two, id: 'third' as Track['id'], title: 'third' };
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
async function opening(tracks: Track[], playing: number, press: (fixture: Fixture) => void, sounds = true) {
	const fixture = setup();
	fixture.queue.adoptCatalogueTracks([three.id]);
	fixture.player.replaceQueue({ tracks, currentIndex: 0 });
	fixture.player.playQueued(playing);
	await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
	const grant = fixture.delayGrant();
	press(fixture);
	await grant.started;
	return { ...fixture, answer: async () => {
		grant.reply(undefined);
		await vi.waitFor(() => expect(fixture.media.preparing).toBe(false));
		if (sounds) await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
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

// Shuffle puts the copy that was picked behind the other one. If the copies are one object, nobody can tell where it went.
test.each([
	['starts in the place that a shuffle gives it', { ...one }, 3, ['second', 'first', 'first']],
	['does not start in the place of the other copy after a shuffle', one, 0, ['second', 'first']]
] as const)('a picked repeat %s', async (_, copy, current, starts) => {
	const fixture = await opening([two, one, three, copy], 0, ({ player }) => player.playQueued(1));
	expect(fixture.player.replaceQueue(shuffleUpcoming(fixture.queue.snapshot, () => 0))).toBe(true);
	expect(ids(fixture)).toEqual(['second', 'third', 'first', 'first']);
	await fixture.answer();
	expect(fixture.queue.snapshot.currentIndex).toBe(current);
	expect(opened(fixture)).toEqual(starts);
});

// Nothing plays yet, as after a reload. The edits put the other copy in the place of the selected one, or before it.
for (const [name, edit, at] of [
	['moving it', ({ player }: Fixture) => player.moveQueuedTrack(1, 3), 3],
	['moving the other copy before it', ({ player }: Fixture) => player.moveQueuedTrack(3, 0), 2],
	['a shuffle of what follows', ({ player, queue }: Fixture) => player.replaceQueue(shuffleUpcoming(queue.snapshot, () => 0)), 1],
	['taking it out', ({ player }: Fixture) => player.removeQueuedTrack(1), undefined]
] as const) {
	test.each([['one object', one], ['an object each', { ...one }]])(`Play on a selected repeat and then ${name} ${at === undefined ? 'starts nothing' : 'starts that copy'} (%s)`, async (_, copy) => {
		const fixture = setup();
		fixture.queue.adoptCatalogueTracks([three.id]);
		fixture.player.replaceQueue({ tracks: [two, one, three, copy], currentIndex: 1 });
		const grant = fixture.delayGrant();
		const playing = fixture.media.playCurrent();
		// A device move waits for what this press started, also when it starts again.
		expect(fixture.media.press).toMatchObject({ plays: true, done: playing });
		await grant.started;
		expect(edit(fixture)).toBe(true);
		const { currentIndex } = fixture.queue.snapshot;
		grant.reply(undefined);
		await playing;
		expect(fixture.queue.snapshot.currentIndex).toBe(at ?? currentIndex);
		expect(fixture.media.audio?.paused).toBe(at === undefined ? undefined : false);
		expect(opened(fixture)).toEqual(at === undefined ? ['first'] : ['first', 'first']);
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

type Audio = ReturnType<Fixture['attach']> & { buffered?: unknown };

test.each(['Next', 'Previous'])('%s to another copy of the song that ended is not taken for an edit', async (press) => {
	const fixture = setup();
	const from = press === 'Next' ? 0 : 1;
	fixture.player.replaceQueue({ tracks: [one, one, two], currentIndex: 0 });
	fixture.player.playQueued(from);
	await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
	const grant = fixture.delayGrant(), audio = fixture.media.audio as unknown as Audio;
	audio.finish();
	audio.paused = true;
	await grant.started;
	if (press === 'Next') fixture.media.nextFromQueue('system');
	else fixture.media.previousFromTransport();
	const chosen = 1 - from;
	expect(fixture.queue.snapshot.currentIndex).toBe(chosen);
	grant.reply(undefined);
	await vi.waitFor(() => expect(fixture.media.preparing).toBe(false));
	await new Promise((resolve) => setTimeout(resolve, 50));
	expect(fixture.queue.snapshot.currentIndex).toBe(chosen);
	expect(opened(fixture)).toHaveLength(2);
	await fixture.media.playCurrent();
	expect(fixture.queue.snapshot.currentIndex).toBe(chosen);
	expect(fixture.media.audio?.paused).toBe(false);
});

test.each([['a picked song', 2], ['Next', undefined]] as const)('%s does not start over a later step to another copy', async (_, pick) => {
	const fixture = await opening([one, one, two], 1, ({ player, media }) => pick ? player.playQueued(pick) : media.nextFromQueue(), false);
	const audio = fixture.media.audio as unknown as Audio;
	audio.ended = audio.paused = true;
	fixture.media.previousFromTransport();
	expect(fixture.queue.snapshot.currentIndex).toBe(0);
	await fixture.answer();
	expect(fixture.queue.snapshot.currentIndex).toBe(0);
	expect(opened(fixture)).toEqual(['first', 'second']);
});

for (const [name, edit, starts] of [
	['taking out the selected copy', ({ player }: Fixture) => player.removeQueuedTrack(1), false],
	['taking out the other copy', ({ player }: Fixture) => player.removeQueuedTrack(2), true],
	['moving the selected copy', ({ player }: Fixture) => player.moveQueuedTrack(1, 2), true]
] as const) {
	test(`${name} while it waits for the last song to end ${starts ? 'still starts it' : 'does not start the other one'}`, async () => {
		const fixture = setup();
		await fixture.play(0);
		fixture.player.replaceQueue({ tracks: [one, two, two], currentIndex: 0 });
		const first = fixture.media.audio as unknown as Audio;
		first.buffered = { length: 1, start: () => 0, end: () => 120 };
		first.currentTime = 118;
		first.dispatchEvent(new Event('timeupdate'));
		await vi.waitFor(() => expect(fixture.media.transition.phase).toBe('starting'));
		const next = fixture.media.audio as unknown as Audio;
		expect(next).not.toBe(first);
		expect(edit(fixture)).toBe(true);
		first.finish();
		await new Promise((resolve) => setTimeout(resolve, 150));
		expect(next.play).toHaveBeenCalledTimes(starts ? 1 : 0);
	});
}

test.each(['a picked song', 'Next'])('%s does not start over a later step, also once the copy that played is taken out', async (press) => {
	const fixture = await opening([one, one, two], 1, ({ player, media }) => press === 'Next' ? media.nextFromQueue() : player.playQueued(2), false);
	const audio = fixture.media.audio as unknown as Audio;
	audio.finish();
	audio.paused = true;
	fixture.media.previousFromTransport();
	expect(fixture.player.removeQueuedTrack(1)).toBe(true);
	await fixture.answer();
	expect(fixture.queue.snapshot.currentIndex).toBe(0);
	expect(opened(fixture)).toEqual(['first', 'second']);
});

test('a picked song that is taken out and added again stays canceled', async () => {
	const fixture = await opening([one, two], 0, ({ player }) => player.playQueued(1));
	expect(fixture.player.removeQueuedTrack(1)).toBe(true);
	fixture.player.replaceQueue(insertTracks(fixture.queue.snapshot, [two]));
	expect(ids(fixture)).toEqual(['first', 'second']);
	await fixture.answer();
	expect(fixture.queue.snapshot.currentIndex).toBe(0);
	expect(opened(fixture)).toEqual(['first', 'second']);
});

// A list that starts again would put its own songs and order back over the edit.
for (const [name, list, edit, edited] of [
	['taking out a copy', [one, two, two, three], ({ player }: Fixture) => void player.removeQueuedTrack(3), ['first', 'second', 'third']],
	['taking out the picked copy', [one, two, two, three], ({ player }: Fixture) => void player.removeQueuedTrack(1), ['first', 'third', 'second']],
	['moving a song', [one, two, { ...two }, three], ({ player }: Fixture) => void player.moveQueuedTrack(3, 1), ['first', 'second', 'second', 'third']],
	['taking the picked song out and adding it again', [one, two, three, { ...three, id: 'fourth' as Track['id'] }], ({ player, queue }: Fixture) => {
		player.removeQueuedTrack(3);
		player.removeQueuedTrack(1);
		player.replaceQueue(insertTracks(queue.snapshot, [two]));
	}, ['first', 'third', 'second']]
] as const) {
	test(`${name} while an album opens leaves the queue as edited, and the song that plays goes on`, async () => {
		const fixture = setup();
		await fixture.play(0);
		fixture.queue.adoptCatalogueTracks([three.id]);
		fixture.player.replaceQueue({ tracks: [one, two, three, two], currentIndex: 0 });
		const grant = fixture.delayGrant();
		const picked = playQueue(fixture.player as never, list, 1, musicOwner);
		await grant.started;
		edit(fixture);
		grant.reply(undefined);
		await picked;
		expect(ids(fixture)).toEqual(edited);
		expect(fixture.queue.snapshot.currentIndex).toBe(0);
		expect(fixture.media.audio?.paused).toBe(false);
		expect(opened(fixture)).toEqual(['first', 'second']);
	});
}

test('opening an album again that is in the queue keeps a move that comes while it opens', async () => {
	const fixture = setup(), repeated = { ...three, id: 'repeated' as Track['id'] }, list = [repeated, { ...repeated }, one, two];
	await playQueue(fixture.player as never, list, 1, musicOwner);
	const grant = fixture.delayGrant();
	const picked = playQueue(fixture.player as never, list, 1, musicOwner);
	await grant.started;
	expect(fixture.player.moveQueuedTrack(3, 2)).toBe(true);
	grant.reply(undefined);
	await picked;
	expect(ids(fixture)).toEqual(['repeated', 'repeated', 'second', 'first']);
});
