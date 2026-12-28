import { expect, test, vi } from 'vitest';
import { currentTrack } from './queue.js';
import { setup } from './fixtures/browserPlayback.js';

type Fake = ReturnType<ReturnType<typeof setup>['attach']> & { buffered?: unknown; currentTime: number };
const wholeTrack = { length: 1, start: () => 0, end: () => 120 };
const advance = (audio: Fake, seconds: number) => {
	audio.currentTime = seconds;
	audio.dispatchEvent(new Event('timeupdate'));
};

async function playing(buffered = true) {
	const fixture = setup();
	await fixture.play(0);
	const first = fixture.media.audio as unknown as Fake;
	expect(first.paused).toBe(false);
	if (buffered) first.buffered = wholeTrack;
	const early = (n = 1) => fixture.requests().filter((body) => body.track_id === 'second' && body.auto_advance).slice(0, n);
	return { ...fixture, first, early };
}

test('a buffered track hands over to its successor with one early grant and keeps playing until it ends', async () => {
	const { media, queue, requests, first, early } = await playing();
	advance(first, 116.8);
	await vi.waitFor(() => expect(media.transition.phase).toBe('armed'));
	expect(early()).toHaveLength(1);
	expect([queue.snapshot.currentIndex, first.pause.mock.calls.length]).toEqual([0, 0]);

	advance(first, 118);
	await vi.waitFor(() => expect(queue.snapshot.currentIndex).toBe(1));
	const successor = media.audio as unknown as Fake & { play: ReturnType<typeof vi.fn> };
	expect(successor).not.toBe(first);
	advance(first, 119.95);
	await vi.waitFor(() => expect(successor.play).toHaveBeenCalledOnce());
	expect(first.pause).not.toHaveBeenCalled();
	const before = requests().length;
	first.ended = true;
	first.dispatchEvent(new Event('ended'));
	expect(first.pause).toHaveBeenCalledOnce();
	expect(requests()).toHaveLength(before);
	expect(media.transition.phase).toBe('idle');
	expect(currentTrack(queue.snapshot)?.id).toBe('second');
});

test('a refused early grant changes nothing, and the ordinary end of track asks again', async () => {
	const { player, media, queue, fetchFn, requests, first, early } = await playing();
	fetchFn.mockResolvedValueOnce(new Response(null, { status: 409 }));
	const announcement = player.queueAnnouncement.text;
	advance(first, 116.8);
	await vi.waitFor(() => expect(early()).toHaveLength(1));
	await vi.waitFor(() => expect(media.transition.phase).toBe('idle'));
	expect([queue.snapshot.currentIndex, first.pause.mock.calls.length, player.queueAnnouncement.text]).toEqual([0, 0, announcement]);
	advance(first, 119.5);
	await Promise.resolve();
	expect(early(2)).toHaveLength(1);

	first.finish();
	await vi.waitFor(() => expect(queue.snapshot.currentIndex).toBe(1));
	expect(requests().filter((body) => body.track_id === 'second')).toHaveLength(2);
});

test('an early grant still in flight never holds back a Next the member presses', async () => {
	const { media, queue, fetchFn, first, early } = await playing();
	let refuse!: (response: Response) => void;
	fetchFn.mockImplementationOnce(() => new Promise((resolve) => { refuse = resolve; }));
	advance(first, 116.8);
	await vi.waitFor(() => expect(early()).toHaveLength(1));
	media.nextFromQueue();
	refuse(new Response(null, { status: 409 }));
	await vi.waitFor(() => expect(queue.snapshot.currentIndex).toBe(1));
});

test('a grant already held when the track ends is used instead of asking again', async () => {
	const { media, queue, requests, first, early } = await playing();
	advance(first, 116.8);
	await vi.waitFor(() => expect(media.transition.phase).toBe('armed'));
	const asked = requests().length;
	first.finish();
	await vi.waitFor(() => expect(queue.snapshot.currentIndex).toBe(1));
	expect(requests()).toHaveLength(asked);
	expect(early()).toHaveLength(1);
});

test.each([
	['the buffer does not reach the end', async () => (await playing(false))],
	['the start of the track is no longer buffered', async () => {
		const f = await playing(false);
		f.first.buffered = { length: 1, start: () => 30, end: () => 120 };
		return f;
	}],
	['repeat-one is on', async () => { const f = await playing(); f.media.setRepeat('one', null); return f; }],
	['a sleep timer will stop at the end of this track', async () => {
		const f = await playing();
		f.media.sleepTimer.start({ kind: 'end-of-track' }, 'Sleep after this track');
		return f;
	}]
])('nothing is requested early when %s', async (_name, prepare) => {
	const { media, first, early } = await prepare();
	advance(first, 117.5);
	await Promise.resolve();
	expect(early()).toHaveLength(0);
	expect(media.transition.phase).toBe('idle');
});

test('pausing while both tracks are playing pauses both, and the old tail is not resumed', async () => {
	const { media, queue, first } = await playing();
	advance(first, 116.8);
	await vi.waitFor(() => expect(media.transition.phase).toBe('armed'));
	advance(first, 118);
	await vi.waitFor(() => expect(queue.snapshot.currentIndex).toBe(1));
	const successor = media.audio as unknown as Fake & { play: ReturnType<typeof vi.fn>; pause: ReturnType<typeof vi.fn> };
	advance(first, 119.95);
	await vi.waitFor(() => expect(successor.play).toHaveBeenCalledOnce());
	media.pauseCurrent();
	expect(first.pause).toHaveBeenCalledOnce();
	expect(successor.pause).toHaveBeenCalledOnce();
	expect(media.transition.phase).toBe('idle');
});

test('a pause before the new track has started cancels its start', async () => {
	const { media, queue, first } = await playing();
	advance(first, 116.8);
	await vi.waitFor(() => expect(media.transition.phase).toBe('armed'));
	advance(first, 118);
	await vi.waitFor(() => expect(queue.snapshot.currentIndex).toBe(1));
	const successor = media.audio as unknown as Fake & { play: ReturnType<typeof vi.fn> };
	media.pauseCurrent();
	advance(first, 119.95);
	await new Promise((resolve) => setTimeout(resolve, 150));
	expect(successor.play).not.toHaveBeenCalled();
	expect(first.pause).toHaveBeenCalledOnce();
});

test.each(['success', 'refusal', 'pause', 'sign out', 'replay'] as const)('an early request spans the end of the track: %s', async (outcome) => {
	const { media, queue, first, delayGrant, requests, src, lifetime } = await playing();
	const delayed = delayGrant();
	advance(first, 119.4);
	await delayed.started;
	first.dispatchEvent(new Event('playing'));
	first.paused = first.ended = true;
	first.dispatchEvent(new Event('pause'));
	first.dispatchEvent(new Event('ended'));
	expect(media.advancing).toBe(true);
	if (outcome === 'pause') media.pauseCurrent();
	if (outcome === 'sign out') lifetime.abort();
	if (outcome === 'replay') {
		first.ended = first.paused = false;
		first.currentTime = 0;
		first.dispatchEvent(new Event('play'));
	}
	delayed.reply(outcome === 'refusal' ? new Response(null, { status: 409 }) : undefined);
	await vi.waitFor(() => expect(media.advancing).toBe(false));
	const [start, ...advances] = requests();
	const next = { track_id: 'second', session_id: start!.session_id, auto_advance: true };
	if (outcome === 'pause' || outcome === 'sign out' || outcome === 'replay') {
		expect(advances).toEqual([next]);
		expect(queue.snapshot.currentIndex).toBe(outcome === 'sign out' ? -1 : 0);
		if (outcome === 'replay') expect(src()).toBe('');
		expect(media.audio?.paused ?? true).toBe(true);
		return;
	}
	await vi.waitFor(() => expect(queue.snapshot.currentIndex).toBe(1));
	expect(requests().slice(1)).toEqual(outcome === 'refusal' ? [next, next] : [next]);
	expect(src()).toBe(`/v1/plays/media/second/${start!.session_id}/play-2`);
	expect(media.audio?.play).toHaveBeenCalledOnce();
});
