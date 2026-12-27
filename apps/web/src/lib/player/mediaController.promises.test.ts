import { afterEach, expect, test, vi } from 'vitest';
import { createMediaController } from './mediaController.js';
import { createQueue } from './queue.js';
import { createQueueController } from './queueController.js';

class FakeAudio extends EventTarget {
	isConnected = true;
	paused = true;
	ended = false;
	error: { code: number } | null = null;
	constructor(readonly source = '/coral') {
		super();
	}
	getAttribute() {
		return this.source;
	}
	play = vi.fn(async () => {
		this.paused = false;
	});
	pause = vi.fn(() => {
		this.paused = true;
	});
	load = vi.fn();
	get element() {
		return this as unknown as HTMLAudioElement;
	}
}

afterEach(() => {
	vi.unstubAllGlobals();
});

test.each([
	{ kind: 'standard', error: new Error('synthetic play flush failure'), category: 'Error' },
	{ kind: 'custom', error: Object.assign(new Error('private detail'), { name: 'Custom-track-123' }), category: 'unknown' },
	{ kind: 'throwing', error: Object.defineProperty(new Error(), 'name', { get() { throw new Error('reading name'); } }), category: 'unknown' }
])('paused Play handles a $kind error name and logs only $category', async ({ error, category }) => {
	const handlers = new Map<string, () => void>();
	vi.stubGlobal('MediaMetadata', class { constructor(public init: unknown) {} });
	vi.stubGlobal('navigator', {
		mediaSession: {
			metadata: null,
			setActionHandler(action: string, handler: (() => void) | null) {
				if (handler) handlers.set(action, handler);
				else handlers.delete(action);
			}
		}
	});
	const track = { id: 'coral', title: 'Coral', artist: 'Artist', streamUrl: '/coral' };
	const queue = createQueueController(createQueue([track]));
	const prepared = queue.prepareLibrary([{ id: 'coral', streamUrl: '/coral' }]);
	queue.publish(prepared.next, queue.begin(prepared.next, 'replace', true), prepared.sources);
	let rejectedFlushes = 0;
	const media = createMediaController(queue, {
		commit: () => true,
		streamFor: () => '',
		flush: () => {
			rejectedFlushes += 1;
			return Promise.reject(error);
		},
		browseCopy: { invalidate: () => {} },
		announce: () => {},
		prepare: async (trackId, _isCurrent, publish) => {
			publish({ trackId, playId: 'synthetic-play', streamUrl: '/coral', isCurrent: () => true });
			return true;
		}
	});
	const audio = new FakeAudio();
	const detach = media.attach(audio.element);
	media.bindPausedTransport(track);

	const errors = vi.spyOn(console, 'error').mockImplementation(() => {});
	const unhandled: unknown[] = [];
	const onRejection = (reason: unknown) => {
		unhandled.push(reason);
	};
	process.on('unhandledRejection', onRejection);
	try {
		const onPlay = handlers.get('play');
		expect(onPlay).toBeTypeOf('function');
		onPlay?.();
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(rejectedFlushes).toBe(1);
		expect(unhandled).toEqual([]);
		expect(errors.mock.calls).toEqual([['media controller callback failed', category]]);
	} finally {
		process.off('unhandledRejection', onRejection);
		errors.mockRestore();
		detach();
	}
});

test('ended event listener catches async handleEnded rejections and logs error name', async () => {
	const first = { id: 'first', title: 'First', artist: 'Artist', streamUrl: '/first' };
	const queue = createQueueController(createQueue([first]));
	let failFlush = false;
	let rejectedFlushes = 0;
	const media = createMediaController(queue, {
		commit: (next) => {
			queue.publish(next, queue.begin(next, 'replace'));
			return queue.snapshot === next;
		},
		flush: () => {
			if (!failFlush) return Promise.resolve();
			rejectedFlushes += 1;
			return Promise.reject(new Error('synthetic queue flush failure'));
		},
		browseCopy: { invalidate: () => {} },
		announce: () => {}
	}, (el, source) => el.getAttribute('src') === source);
	media.setRepeat('one', null);
	const audio = new FakeAudio('/first');
	const detach = media.attach(audio.element);

	const errors = vi.spyOn(console, 'error').mockImplementation(() => {});
	const unhandled: unknown[] = [];
	const onRejection = (reason: unknown) => {
		unhandled.push(reason);
	};
	process.on('unhandledRejection', onRejection);
	try {
		await media.playSelected(queue.snapshot, 0, { streamUrl: '/first', isCurrent: () => true });
		audio.paused = false;
		audio.dispatchEvent(new Event('playing'));
		failFlush = true;
		audio.ended = true;
		audio.dispatchEvent(new Event('ended'));
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(rejectedFlushes).toBe(1);
		expect(unhandled).toEqual([]);
		expect(errors).toHaveBeenCalledWith('media controller callback failed', 'Error');
	} finally {
		process.off('unhandledRejection', onRejection);
		errors.mockRestore();
		detach();
	}
});
