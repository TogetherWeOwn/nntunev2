import { expect, test, vi } from 'vitest';
import { currentTrack, insertTracks } from './queue.js';
import { setup } from './fixtures/browserPlayback.js';

type Fixture = ReturnType<typeof setup>;
const addThird = ({ player, queue }: Fixture) => {
	queue.adoptCatalogueTracks(['third']);
	expect(player.replaceQueue(insertTracks(queue.snapshot, [{ id: 'third', title: 'third', artist: '', streamUrl: '' }]))).toBe(true);
};
const opened = ({ requests }: Fixture) => requests().filter(({ play_id }) => !play_id).map(({ track_id }) => track_id);

/** The first song has ended, and the second one's grant is on its way. */
async function betweenSongs(before?: (fixture: Fixture) => void) {
	const fixture = setup();
	await fixture.play(0);
	before?.(fixture);
	const grant = fixture.delayGrant();
	const first = fixture.media.audio as unknown as ReturnType<Fixture['attach']>;
	first.finish();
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
