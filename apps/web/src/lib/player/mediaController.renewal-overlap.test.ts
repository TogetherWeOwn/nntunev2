import { expect, test, vi } from 'vitest';
import { get } from 'svelte/store';
import { createMediaController, type MediaSelection } from './mediaController.js';
import { createQueue } from './queue.js';
import { createQueueController } from './queueController.js';

const track = { id: 'coral', title: 'Coral', artist: '', streamUrl: '/coral' };
const INTERRUPTED_SEEK = 84;

class InterruptedAudio extends EventTarget {
	constructor(readonly source = track.streamUrl) { super(); }
	readonly isConnected = true;
	paused = true;
	ended = false;
	seeking = false;
	error: { code: number } | null = { code: 2 };
	durationValue = 120;
	position = INTERRUPTED_SEEK;
	readonly writes: number[] = [];
	getAttribute() { return this.source; }
	get duration() { return this.durationValue; }
	get seekable() { return { length: 1, start: () => 0, end: () => this.durationValue }; }
	get currentTime() { return this.position; }
	set currentTime(value: number) { this.writes.push(value); if (Number.isFinite(this.durationValue)) this.position = value; }
	load = vi.fn(() => { this.error = null; this.position = 0; this.durationValue = NaN; this.paused = true; });
	play = vi.fn(async () => { this.paused = false; });
	pause = vi.fn(() => { this.paused = true; });
	emit(type: string) { this.dispatchEvent(new Event(type)); }
	get element() { return this as unknown as HTMLAudioElement; }
}

function interruptedPrivatePlayback(selected = track) {
	const queue = createQueueController(createQueue([selected]));
	const renewals: { resolve: () => void; settled: Promise<boolean>; trackId: string; retry?: boolean }[] = [];
	let tail: Promise<unknown> = Promise.resolve();
	const prepare: NonNullable<MediaSelection['prepare']> = (trackId, isCurrent, publish, options) => {
		const response = Promise.withResolvers<void>();
		const settled = tail.then(() => response.promise).then(() => {
			if (!isCurrent()) return false;
			publish({ streamUrl: selected.streamUrl, trackId, playId: 'private_browser_play', isCurrent: () => true });
			return true;
		});
		renewals.push({ resolve: response.resolve, settled, trackId, retry: options?.retry });
		tail = settled;
		return settled;
	};
	const media = createMediaController(queue, {
		commit: () => true, flush: async () => {}, browseCopy: { invalidate: () => {} }, announce: () => {}, prepare
	}, (audio, source) => audio.getAttribute('src') === source);
	const audio = new InterruptedAudio(selected.streamUrl);
	media.attach(audio.element);
	audio.emit('error');
	return { media, audio, renewals, status: () => get(media.playbackStatus) };
}

async function settle(renewal: { settled: Promise<boolean> }) {
	await renewal.settled;
	for (let turn = 0; turn < 5; turn++) await Promise.resolve();
}

async function singleRenewalRestore() {
	const { media, audio, renewals } = interruptedPrivatePlayback();
	const retry = media.retryCurrent();
	renewals[0].resolve();
	await settle(renewals[0]);
	audio.durationValue = 120;
	audio.emit('loadedmetadata');
	await retry;
	return audio.writes;
}

test('overlapping Retry renewals during an interrupted seek restore it once', async () => {
	const restore = await singleRenewalRestore();
	expect(restore.length).toBeGreaterThan(0);
	expect(new Set(restore)).toEqual(new Set([INTERRUPTED_SEEK]));
	const { media, audio, renewals, status } = interruptedPrivatePlayback({
		...track, id: 'lagoon', title: 'Lagoon', streamUrl: '/private/lagoon'
	});
	expect(status()).toBe('error');

	const first = media.retryCurrent();
	const second = media.retryCurrent();
	expect(renewals.map(({ retry }) => retry)).toEqual([true, true]);
	expect(renewals.map(({ trackId }) => trackId)).toEqual(['lagoon', 'lagoon']);
	const [older, newer] = renewals;
	expect(audio.load).not.toHaveBeenCalled();
	expect(audio.position).toBe(INTERRUPTED_SEEK);

	older.resolve();
	await settle(older);
	expect(await older.settled).toBe(false);
	expect(audio.load).not.toHaveBeenCalled();
	expect(audio.writes).toEqual([]);
	expect({ paused: audio.paused, position: audio.position, status: status() })
		.toEqual({ paused: true, position: INTERRUPTED_SEEK, status: 'error' });

	newer.resolve();
	await settle(newer);
	expect(await newer.settled).toBe(true);
	expect(audio.load).toHaveBeenCalledOnce();
	expect(audio.position).toBe(0);
	audio.durationValue = 120;
	audio.emit('loadedmetadata');
	expect(audio.writes).toEqual(restore);
	expect(audio.position).toBe(INTERRUPTED_SEEK);
	expect(audio.play).toHaveBeenCalledOnce();
	expect(status()).toBe('playing');
	await Promise.all([first, second]);

	media.seek(1, 100);
	expect(audio.load).toHaveBeenCalledOnce();
	expect(audio.play).toHaveBeenCalledOnce();
	expect(audio.pause).not.toHaveBeenCalled();
	expect(audio.writes).toEqual([...restore, 100]);
	expect({ paused: audio.paused, position: audio.position, status: status() })
		.toEqual({ paused: false, position: 100, status: 'playing' });
});

test('Retry returns to the last settled position when the browser emptied the element first', async () => {
	const { media, audio, renewals, status } = interruptedPrivatePlayback();
	audio.error = null;
	audio.emit('timeupdate');
	audio.position = 0;
	audio.durationValue = NaN;
	audio.emit('emptied');
	audio.error = { code: 2 };
	audio.emit('error');

	const retry = media.retryCurrent();
	renewals[0].resolve();
	await settle(renewals[0]);
	audio.durationValue = 120;
	audio.emit('loadedmetadata');
	await retry;
	expect(audio.position).toBe(INTERRUPTED_SEEK);
	expect(status()).toBe('playing');
});
