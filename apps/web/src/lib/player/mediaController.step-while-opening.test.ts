import { expect, test, vi } from 'vitest';
import { currentTrack, insertTracks } from './queue.js';
import { setup } from './fixtures/browserPlayback.js';

type Fixture = ReturnType<typeof setup>;

const add = ({ player, queue }: Fixture, id: string) => {
	queue.adoptCatalogueTracks([id]);
	expect(player.replaceQueue(insertTracks(queue.snapshot, [{ id, title: id, artist: '', streamUrl: '' }]))).toBe(true);
};
const songOf = (locator: string | null) => locator?.split('/')[4];
const selected = ({ queue }: Fixture) => currentTrack(queue.snapshot)?.id;
const opened = ({ requests }: Fixture) => requests().filter(({ play_id }) => !play_id).map(({ track_id }) => track_id);
const settled = () => new Promise((resolve) => setTimeout(resolve, 50));

/** The queue is first, second, third, fourth, with `index` selected and nothing opened. `sounded` lists every song that was told to play. */
function selectedSong(index = 0) {
	const fixture = setup();
	const sounded: (string | undefined)[] = [];
	const attach = fixture.media.attach;
	fixture.media.attach = (audio) => {
		const play = audio.play.bind(audio);
		audio.play = () => { sounded.push(songOf(audio.getAttribute('src'))); return play(); };
		audio.pause = () => { Object.assign(audio, { paused: true }); };
		return attach(audio);
	};
	add(fixture, 'third');
	add(fixture, 'fourth');
	expect(fixture.player.replaceQueue({ ...fixture.queue.snapshot, currentIndex: index })).toBe(true);
	return { ...fixture, sounded };
}

/** Play was pressed on the selected song, and the answer to its start is held. */
async function opening(index = 0) {
	const fixture = selectedSong(index);
	const grant = fixture.delayGrant();
	const pressed = fixture.media.playCurrent();
	await grant.started;
	return { ...fixture, grant, pressed };
}

const steps = [
	['Next', 'first', 'second', 0, ({ media }: Fixture) => media.nextFromQueue('system')],
	['a remote Next', 'first', 'second', 0, ({ media }: Fixture) => media.nextFromQueue()],
	['Previous', 'second', 'first', 1, ({ media }: Fixture) => media.previousFromTransport()]
] as const;

test.each(steps)('%s before the answer to Play starts the song that it selects, once', async (_, skipped, wanted, index, press) => {
	const fixture = await opening(index);
	press(fixture);
	expect(selected(fixture)).toBe(wanted);
	fixture.grant.reply(undefined);
	await vi.waitFor(() => expect(fixture.sounded).toEqual([wanted]));
	await fixture.pressed;
	await settled();
	expect(opened(fixture)).toEqual([skipped, wanted]);
	expect([fixture.sounded, selected(fixture), fixture.media.audio?.paused]).toEqual([[wanted], wanted, false]);
});

test.each(steps)('%s carries pending Play between adjacent copies of the same song', async (_, _from, _to, index, press) => {
	const fixture = selectedSong(index);
	const { queue, player, media } = fixture;
	const state = queue.snapshot;
	const first = state.tracks[0]!;
	expect(player.replaceQueue({ ...state, tracks: [first, first, ...state.tracks.slice(2)] })).toBe(true);
	const grant = fixture.delayGrant();
	const pressed = media.playCurrent();
	await grant.started;
	press(fixture);
	expect(queue.snapshot.currentIndex).toBe(1 - index);
	grant.reply(undefined);
	await pressed;
	await vi.waitFor(() => expect(fixture.sounded).toEqual(['first']));
	expect(opened(fixture)).toEqual(['first', 'first']);
	expect(queue.snapshot.currentIndex).toBe(1 - index);
	expect(media.audio?.paused).toBe(false);
});

test('two Next presses while hidden songs load during playback start the third song', async () => {
	const hidden = Promise.withResolvers<boolean>();
	const fixture = setup(60, true, undefined, () => hidden.promise);
	add(fixture, 'third');
	await fixture.media.playCurrent();
	expect(fixture.media.audio?.paused).toBe(false);
	fixture.media.nextFromQueue('system');
	fixture.media.nextFromQueue('system');
	expect(selected(fixture)).toBe('first');
	hidden.resolve(true);
	await vi.waitFor(() => expect(selected(fixture)).toBe('third'));
	expect(opened(fixture)).toEqual(['first', 'third']);
	expect(fixture.media.audio?.paused).toBe(false);
});

test('two Next presses while hidden songs load carry the opening Play to the third song', async () => {
	const hidden = Promise.withResolvers<boolean>();
	const fixture = setup(60, true, undefined, () => hidden.promise);
	add(fixture, 'third');
	const grant = fixture.delayGrant();
	const pressed = fixture.media.playCurrent();
	await grant.started;
	fixture.media.nextFromQueue('system');
	fixture.media.nextFromQueue('system');
	expect(selected(fixture)).toBe('first');
	hidden.resolve(true);
	await hidden.promise;
	grant.reply(undefined);
	await pressed;
	await vi.waitFor(() => expect(opened(fixture)).toEqual(['first', 'third']));
	expect(selected(fixture)).toBe('third');
});

test('Next pressed twice before the answer starts only the last song', async () => {
	const fixture = await opening();
	fixture.media.nextFromQueue('system');
	fixture.media.nextFromQueue('system');
	fixture.grant.reply(undefined);
	await vi.waitFor(() => expect(fixture.sounded).toEqual(['third']));
	await settled();
	expect(opened(fixture)).toEqual(['first', 'third']);
});

test('Next still starts its song when the start of the skipped one is refused', async () => {
	const fixture = await opening();
	fixture.media.nextFromQueue('system');
	fixture.grant.reply(new Response(null, { status: 503 }));
	await vi.waitFor(() => expect(fixture.sounded).toEqual(['second']));
	expect(fixture.player.queueAnnouncement.text).toBe('Playing second.');
});

test('an edit after Play and Next still starts the selected song', async () => {
	const fixture = await opening();
	fixture.media.nextFromQueue('system');
	add(fixture, 'fifth');
	fixture.grant.reply(undefined);
	await vi.waitFor(() => expect(fixture.sounded).toEqual(['second']));
	await settled();
	expect(opened(fixture)).toEqual(['first', 'second']);
});

test.each(steps)('%s before a paused song goes on starts the song that it selects', async (_, from, wanted, index, press) => {
	const fixture = selectedSong(index);
	await fixture.media.playCurrent();
	fixture.media.pauseCurrent();
	const grant = fixture.delayGrant();
	const play = fixture.media.playCurrent();
	await grant.started;
	press(fixture);
	grant.reply(undefined);
	await vi.waitFor(() => expect(fixture.sounded).toEqual([from, wanted]));
	await play;
	expect(opened(fixture)).toEqual([from, wanted]);
	expect(fixture.media.audio?.paused).toBe(false);
});

test('Next after a song has ended, while the one after it is being opened, starts that one', async () => {
	const fixture = selectedSong();
	await fixture.media.playCurrent();
	const grant = fixture.delayGrant();
	const audio = fixture.media.audio as unknown as ReturnType<Fixture['attach']>;
	audio.finish();
	await grant.started;
	fixture.media.nextFromQueue('system');
	grant.reply(undefined);
	await vi.waitFor(() => expect(fixture.sounded).toEqual(['first', 'second']));
	await settled();
	expect(selected(fixture)).toBe('second');
	expect(fixture.media.audio?.paused).toBe(false);
});

test.each(steps)('%s only selects while nothing was asked to play', async (_, from, wanted, index, press) => {
	const fixture = selectedSong(index);
	press(fixture);
	await settled();
	expect([selected(fixture), opened(fixture), fixture.sounded]).toEqual([wanted, [], []]);

	const paused = selectedSong(index);
	await paused.media.playCurrent();
	paused.media.pauseCurrent();
	press(paused);
	await settled();
	expect([selected(paused), opened(paused), paused.sounded]).toEqual([wanted, [from], [from]]);
});

test.each(steps)('%s only selects when Pause came after Play', async (_, from, wanted, index, press) => {
	const fixture = await opening(index);
	fixture.media.pauseCurrent();
	press(fixture);
	fixture.grant.reply(undefined);
	await fixture.pressed;
	await settled();
	expect([selected(fixture), opened(fixture), fixture.sounded]).toEqual([wanted, [from], []]);
});

test.each(['pause', 'pick', 'clear', 'account switch'] as const)('%s wins over Play and Next', async (interruption) => {
	const fixture = await opening();
	fixture.media.nextFromQueue('system');
	if (interruption === 'pause') fixture.media.pauseCurrent();
	else if (interruption === 'pick') fixture.player.playQueued(2);
	else if (interruption === 'clear') expect(fixture.player.clearQueuedTracks()).toBe(true);
	else fixture.lifetime.abort();
	fixture.grant.reply(undefined);
	await fixture.pressed;
	await settled();
	const picked = interruption === 'pick' ? ['third'] : [];
	expect([opened(fixture), fixture.sounded]).toEqual([['first', ...picked], picked]);
	if (interruption === 'pause') expect(selected(fixture)).toBe('second');
});

test.each([false, true])('Play after Pause supersedes a pending resume (Next: %s)', async (next) => {
	const fixture = selectedSong();
	const { media } = fixture;
	await media.playCurrent();
	media.pauseCurrent();
	const grant = fixture.delayGrant();
	const resume = media.playCurrent();
	await grant.started;
	media.pauseCurrent();
	const replay = media.playCurrent();
	if (next) media.nextFromQueue('system');
	grant.reply(undefined);
	await Promise.all([resume, replay]);
	const wanted = next ? 'second' : 'first';
	await vi.waitFor(() => expect(fixture.sounded).toEqual(['first', wanted]));
	expect(selected(fixture)).toBe(wanted);
	expect(media.audio?.paused).toBe(false);
});

test('Next while native play is settling after approval starts the next song', async () => {
	const fixture = selectedSong();
	const { media } = fixture;
	const attach = media.attach;
	const started = Promise.withResolvers<void>(), finish = Promise.withResolvers<void>();
	media.attach = (audio) => {
		const detach = attach(audio);
		const play = audio.play.bind(audio);
		audio.play = async () => {
			await play();
			started.resolve();
			await finish.promise;
		};
		return detach;
	};
	const opening = media.playCurrent();
	await started.promise;
	media.nextFromQueue('system');
	finish.resolve();
	await opening;
	await vi.waitFor(() => expect(fixture.sounded).toEqual(['first', 'second']));
	expect(selected(fixture)).toBe('second');
	expect(media.audio?.paused).toBe(false);
});

test('Play after pausing a pending pick', async () => {
	const fixture = selectedSong();
	const { media, player } = fixture;
	await media.playCurrent();
	const grant = fixture.delayGrant();
	player.playQueued(1);
	await grant.started;
	media.pauseCurrent();
	const replay = media.playCurrent();
	grant.reply(undefined);
	await replay;
	await settled();
	expect(fixture.sounded).toEqual(['first', 'second']);
	expect(selected(fixture)).toBe('second');
	expect(media.audio?.paused).toBe(false);
});
