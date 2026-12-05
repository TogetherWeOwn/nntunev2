import { expect, test, vi } from 'vitest';
import { get } from 'svelte/store';
import { clearMiniPlayerHint, onMiniPlayerHint, readMiniPlayerHint, type MiniPlayerHint } from '../shell/mini-player.js';
import { createPlayerController } from './controller.svelte.js';
import { createQueue, currentTrack } from './queue.js';

test('route-independent move, remove and clear preserve queue identity and report only real edits', () => {
	const initial = createQueue([
		{ id: 'first', title: 'Intro', artist: '', streamUrl: '/first' },
		{ id: 'second', title: 'Intro', artist: '', streamUrl: '/second' },
		{ id: 'last', title: 'Outro', artist: '', streamUrl: '/last' }
	]);
	const player = createPlayerController(initial, { flush: async () => {} });
	const { moveQueuedTrack, removeQueuedTrack, clearQueuedTracks, queue } = player;
	const ids = () => queue.snapshot.tracks.map(({ id }) => id);
	try {
		expect(moveQueuedTrack(0, 1)).toBe(true);
		expect(ids()).toEqual(['second', 'first', 'last']);
		expect(currentTrack(queue.snapshot)?.id).toBe('first');
		expect(player.mediaRevision).toBe(0);
		expect(player.queueAnnouncement).toEqual({ text: 'Intro moved to 2 of 3', version: 0 });
		const moved = queue.snapshot;
		const revision = queue.revision;
		const announcement = player.queueAnnouncement;
		expect(moveQueuedTrack(1, 1)).toBe(false);
		expect(moveQueuedTrack(0, 3)).toBe(false);
		expect(removeQueuedTrack(0.5)).toBe(false);
		expect(queue.snapshot).toBe(moved);
		expect(queue.revision).toBe(revision);
		expect(player.queueAnnouncement).toBe(announcement);

		expect(removeQueuedTrack(0)).toBe(true);
		expect(ids()).toEqual(['first', 'last']);
		expect(currentTrack(queue.snapshot)?.id).toBe('first');
		expect(player.mediaRevision).toBe(0);
		expect(player.queueAnnouncement).toEqual({ text: 'Intro removed from the queue.', version: 1 });
		expect(removeQueuedTrack(0)).toBe(true);
		expect(ids()).toEqual(['last']);
		expect(currentTrack(queue.snapshot)?.id).toBe('last');
		expect(player.mediaRevision).toBe(1);
		expect(player.queueAnnouncement).toEqual({ text: 'Intro removed from the queue.', version: 2 });

		expect(clearQueuedTracks()).toBe(true);
		expect(queue.snapshot).toEqual(createQueue([]));
		expect(player.queueAnnouncement).toEqual({ text: 'Queue cleared.', version: 3 });
		const cleared = queue.snapshot;
		const clearedRevision = queue.revision;
		expect(clearQueuedTracks()).toBe(false);
		expect(queue.snapshot).toBe(cleared);
		expect(queue.revision).toBe(clearedRevision);
		expect(player.queueAnnouncement).toEqual({ text: 'Queue cleared.', version: 3 });
	} finally {
		player.destroy();
		clearMiniPlayerHint();
	}
});

test('Library add and Play next share the session with queued Play next, reorder, remove and clear', () => {
	const [first, second, third, fourth] = ['first', 'second', 'third', 'fourth'].map((id) => ({
		id, title: id, artist: '', streamUrl: `/audio/${id}`
	}));
	const player = createPlayerController(createQueue([first]), { flush: async () => {} });
	const { queue } = player;
	const ids = () => queue.snapshot.tracks.map(({ id }) => id);
	try {
		expect(player.reconcileLibrary([first, second, third, fourth], () => true)).toBe(true);
		expect(player.appendLibraryTracks([first.id, second.id, 'stale', third.id, second.id], [first, second, third]))
			.toEqual({ added: 2, skipped: 1 });
		expect(ids()).toEqual(['first', 'second', 'third']);
		expect(queue.snapshot.tracks[1].streamUrl).toBe('');
		expect(player.queueTracksNext([fourth])).toBe(true);
		expect(ids()).toEqual(['first', 'fourth', 'second', 'third']);

		// The queue selection is authoritative even when the Library view has been replaced.
		expect(player.playQueuedTracksNext([second.id, 'stale', third.id])).toBe(true);
		expect(ids()).toEqual(['first', 'second', 'third', 'fourth']);
		player.announceQueue('Earlier feedback', true);
		expect(player.playQueuedTrackNext(3)).toBe(true);
		expect(ids()).toEqual(['first', 'fourth', 'second', 'third']);
		expect(player.queueAnnouncement.text).toBe('');
		expect(player.reorderQueuedTracks([third.id, 'stale'], first.id)).toBe(true);
		expect(ids()).toEqual(['third', 'first', 'fourth', 'second']);
		expect(player.removeQueuedTracks([third.id, second.id, 'stale'])).toBe(true);
		expect(ids()).toEqual(['first', 'fourth']);
		expect(currentTrack(queue.snapshot)).toBe(first);
		expect(player.mediaRevision).toBe(0);

		const revision = queue.revision;
		expect(player.reorderQueuedTracks([fourth.id], 'missing-anchor')).toBe(false);
		expect(player.removeQueuedTracks(['stale'])).toBe(false);
		expect(queue.revision).toBe(revision);

		expect(player.removeQueuedTracks([first.id])).toBe(true);
		expect(currentTrack(queue.snapshot)).toBe(fourth);
		expect(player.mediaRevision).toBe(1);
		expect(player.clearQueuedTracks()).toBe(true);
		expect(queue.snapshot).toEqual(createQueue([]));
		expect(player.mediaRevision).toBe(2);
	} finally {
		player.destroy();
		clearMiniPlayerHint();
	}
});

const editActions = {
	move: (player: ReturnType<typeof createPlayerController>) => player.moveQueuedTrack(0, 1),
	remove: (player: ReturnType<typeof createPlayerController>) => player.removeQueuedTrack(0),
	clear: (player: ReturnType<typeof createPlayerController>) => player.clearQueuedTracks()
};

test.each(Object.entries(editActions))('%s cannot report a queue edit superseded by auth purge', (_name, edit) => {
	const initial = createQueue(['old-first', 'old-second'].map((id) => ({ id, title: id, artist: '', streamUrl: '' })));
	const player = createPlayerController(initial, { flush: async () => {} });
	player.announceQueue('Earlier feedback', true);
	let purged = false;
	const stop = player.queue.subscribe((snapshot) => {
		if (snapshot === initial || purged) return;
		purged = true;
		player.purgeAtAuthBoundary();
	});
	try {
		expect(edit(player)).toBe(false);
		expect(purged).toBe(true);
		expect(player.queue.snapshot).toEqual(createQueue([]));
		expect(player.queueAnnouncement).toEqual({ text: '', version: 1 });
		expect(edit(player)).toBe(false);
		expect(readMiniPlayerHint()).toBeNull();
	} finally {
		stop();
		player.destroy();
	}
});

test('queue commits publish only display metadata and skip same-object Library refreshes', () => {
	const player = createPlayerController(createQueue([]), {
		flush: async () => {}
	});
	const next = {
		tracks: [
			{ id: 'first', title: 'First', artist: 'First Artist', streamUrl: '' },
			{ id: 'selected', title: ' ', artist: '\t', streamUrl: '/test-audio/selected', album: 'Not a hint field' }
		],
		currentIndex: 1
	};
	const seen = vi.fn((_hint: MiniPlayerHint | null) => player.queue.snapshot);
	const stop = onMiniPlayerHint(seen);
	seen.mockClear(); // Skip the store's initial delivery.
	try {
		expect(player.replaceQueue(next)).toBe(true);
		expect(player.reconcileLibrary(next.tracks, () => true)).toBe(true);
		const previous = player.queue.sourceForQueuedPlay('selected');
		expect(previous?.streamUrl).toBe('/test-audio/selected');
		const versions = () => [player.mediaRevision, player.media.attachmentVersion, player.queue.revision];
		const before = versions();
		expect(player.reconcileLibrary([
			next.tracks[0],
			{ id: 'selected', streamUrl: '/test-audio/z-first' },
			{ id: 'selected', streamUrl: '/test-audio/a-second' }
		], () => true)).toBe(true);
		expect(player.queue.snapshot).toBe(next);
		expect(versions()).toEqual(before);
		expect(previous?.isCurrent()).toBe(false);
		expect(player.queue.hasLibrarySource('selected', '/test-audio/selected')).toBe(false);
		expect(player.queue.sourceForQueuedPlay('selected')?.streamUrl).toBe('/test-audio/z-first');
		expect(player.queue.sourceForQueuedPlay('selected', '/test-audio/a-second')?.streamUrl).toBe('/test-audio/a-second');
		expect(player.queue.sourceForQueuedPlay('selected', '/test-audio/selected')?.streamUrl).toBe('/test-audio/selected');
		expect(seen.mock.calls).toStrictEqual([[{ trackId: 'selected', title: 'selected', artist: null }]]);
		expect(seen.mock.results[0].value).toBe(next);

		expect(player.commitQueue(createQueue([]), 'clear')).toBe(true);
		expect(seen.mock.calls).toHaveLength(2);
		expect(seen).toHaveBeenLastCalledWith(null);
	} finally {
		stop();
		clearMiniPlayerHint();
	}
});

test('an authoritative empty snapshot clears queue and all Library evidence', () => {
	const initial = createQueue([{ id: 'coral', title: 'Coral', artist: '', streamUrl: '/coral' }]);
	const player = createPlayerController(initial, { flush: async () => {} });
	expect(player.reconcileLibrary([...initial.tracks, { id: 'reef', streamUrl: '/reef' }], () => true)).toBe(true);
	const previous = player.queue.sourceForQueuedPlay('reef');
	expect(previous?.streamUrl).toBe('/reef');

	try {
		expect(player.reconcileLibrary([], () => true)).toBe(true);
		expect(player.queue.snapshot).toEqual(createQueue([]));
		expect(player.queue.sourceForQueuedPlay('coral')).toBeNull();
		expect(player.queue.sourceForQueuedPlay('reef')).toBeNull();
		expect(previous?.isCurrent()).toBe(false);
	} finally {
		clearMiniPlayerHint();
	}
});

test.each([false, true])('a receipt superseded in the before-commit hook cannot publish (queue changed: %s)', (queueChanged) => {
	const initial = createQueue([{ id: 'coral', title: 'Coral', artist: '', streamUrl: '/coral' }]);
	const player = createPlayerController(initial, { flush: async () => {} });
	expect(player.reconcileLibrary(initial.tracks, () => true)).toBe(true);
	let current = true;
	const staleItems = queueChanged ? [] : [{ id: 'coral', streamUrl: '/stale' }];
	expect(player.reconcileLibrary(staleItems, () => current, (changed) => {
		expect(changed).toBe(queueChanged);
		expect(player.queue.snapshot).toBe(initial);
		expect(player.queue.sourceForQueuedPlay('coral')?.streamUrl).toBe('/coral');
		current = false;
		expect(player.reconcileLibrary([{ id: 'coral', streamUrl: '/fresh' }], () => true)).toBe(true);
	})).toBe(false);
	expect(player.queue.snapshot).toBe(initial);
	expect(player.queue.sourceForQueuedPlay('coral')?.streamUrl).toBe('/fresh');
	expect(player.queue.hasLibrarySource('coral', '/stale')).toBe(false);
});

test('queue feedback preserves replay keys across refresh and replacement', () => {
	const initial = createQueue([]);
	const effects = { flush: async () => {} };
	const player = createPlayerController(initial, effects);
	const other = createPlayerController(initial, effects);
	const text = 'Queue cleared.';

	player.announceQueue(text, true);
	expect(player.queueAnnouncement).toEqual({ text, version: 1 });
	player.announceQueue(text, true);
	player.announceQueue('Order updated.');
	expect(player.queueAnnouncement).toEqual({ text: 'Order updated.', version: 2 });

	expect(player.reconcileLibrary([], () => true)).toBe(true);
	expect(player.queue.snapshot).toBe(initial);
	expect(player.queueAnnouncement).toEqual({ text: 'Order updated.', version: 2 });
	expect(player.replaceQueue(createQueue([]))).toBe(true);
	expect(player.queueAnnouncement).toEqual({ text: '', version: 2 });
	expect(other.queueAnnouncement).toEqual({ text: '', version: 0 });
});

test('an accepted replacement clears only its own browse-copy feedback', () => {
	const initial = createQueue([{ id: 'coral', title: 'Coral', artist: '', streamUrl: '/coral' }]);
	const effects = { flush: async () => {} };
	const player = createPlayerController(initial, effects);
	const other = createPlayerController(initial, effects);
	const empty = createQueue([]);
	for (const { browseCopy } of [player, other]) {
		browseCopy.settle(browseCopy.invalidate(), 'Copied link for Coral.', null);
	}

	try {
		expect(player.reconcileLibrary(initial.tracks, () => true)).toBe(true);
		const previous = player.queue.sourceForQueuedPlay('coral');
		const beforeCommit = vi.fn();
		expect(player.reconcileLibrary([], () => false, beforeCommit)).toBe(false);
		expect(beforeCommit).not.toHaveBeenCalled();
		expect(player.queue.snapshot).toBe(initial);
		expect(previous?.isCurrent()).toBe(true);
		expect(player.browseCopy.feedback.status).toBe('Copied link for Coral.');
		expect(player.replaceQueue(empty)).toBe(true);
		expect(player.browseCopy.feedback).toEqual({ status: '', fallbackUrl: null });
		expect(other.browseCopy.feedback.status).toBe('Copied link for Coral.');
	} finally {
		clearMiniPlayerHint();
	}
});

test.each([
	['success', { status: 'Copied link for Coral.', fallbackUrl: null }],
	['manual fallback', { status: '', fallbackUrl: 'https://example.test/library?track=coral' }]
] as const)('auth reset retires a browse-copy receipt for %s on that player only', (_, outcome) => {
	const initial = createQueue([]);
	const effects = { flush: async () => {} };
	const player = createPlayerController(initial, effects);
	const other = createPlayerController(initial, effects);
	const old = player.browseCopy.invalidate();
	const otherReceipt = other.browseCopy.invalidate();
	const empty = { status: '', fallbackUrl: null };
	player.browseCopy.settle(old, outcome.status, outcome.fallbackUrl);
	other.browseCopy.settle(otherReceipt, 'Copied another link.', null);

	player.purgeAtAuthBoundary();
	expect(player.browseCopy.feedback).toEqual(empty);
	expect(other.browseCopy.feedback).toEqual({ status: 'Copied another link.', fallbackUrl: null });
	player.browseCopy.settle(old, outcome.status, outcome.fallbackUrl);
	expect(player.browseCopy.feedback).toEqual(empty);
	other.browseCopy.settle(otherReceipt, outcome.status, outcome.fallbackUrl);
	expect(other.browseCopy.feedback).toEqual(outcome);
	expect(player.browseCopy.feedback).toEqual(empty);

	const fresh = player.browseCopy.invalidate();
	player.browseCopy.settle(fresh, outcome.status, outcome.fallbackUrl);
	expect(player.browseCopy.feedback).toEqual(outcome);
});

test('final teardown retires all receipts before native pause and leaves a fresh player alone', async () => {
	const initial = createQueue([{ id: 'coral', title: 'Coral', artist: '', streamUrl: '/coral' }]);
	const { promise, resolve } = Promise.withResolvers<void>();
	const flush = vi.fn(() => promise);
	const matchesNative = (audio: HTMLAudioElement, source: string) =>
		audio.isConnected && audio.getAttribute('src') === source;
	const player = createPlayerController(initial, { flush }, matchesNative);
	const fresh = createPlayerController(initial, { flush: async () => {} }, matchesNative);
	const makeAudio = () => Object.assign(new EventTarget(), {
		paused: false, ended: false, isConnected: true, getAttribute: () => '/coral',
		play: vi.fn(async () => {}), pause: vi.fn(), currentTime: 0, duration: 120
	});
	const oldAudio = makeAudio();
	const listen = vi.spyOn(oldAudio, 'addEventListener');
	const detach = player.media.attach(oldAudio as unknown as HTMLAudioElement);
	const [event, listener, options] = listen.mock.calls[0]!;
	const signal = (options as AddEventListenerOptions).signal;
	const deliverOldPlay = () => (listener as EventListener)({ type: event, currentTarget: oldAudio } as unknown as Event);

	try {
		expect(player.reconcileLibrary(initial.tracks, () => true)).toBe(true);
		const source = player.queue.sourceForQueuedPlay('coral')!;
		const playing = player.media.playSelected(initial, 0, source);
		expect(flush).toHaveBeenCalledOnce();
		const snapshot = player.queue.snapshot;
		const operation = player.queue.begin(snapshot, 'replace');
		const playback = player.queue.revision;
		const target = { trackId: 'coral', seconds: 45 };
		const retry = player.media.captureShareSeek(player.media.beginShareInput(), target, () => true)!;
		expect(player.media.pendingShareSeek).toMatchObject(target);
		const copy = player.browseCopy.invalidate();
		player.browseCopy.settle(copy, 'Earlier copy', null);
		const oldAttachment = player.media.attachment!;
		const announcement = player.queueAnnouncement;
		const empty = createQueue([]);

		const freshAudio = makeAudio();
		oldAudio.pause.mockImplementationOnce(() => {
			expect(player.queue.isCurrentOperation(operation)).toBe(false);
			expect(player.queue.isCurrent(playback)).toBe(false);
			expect(source.isCurrent()).toBe(false);
			expect(player.media.pendingShareSeek).toBeNull();
			expect(player.media.attachment).toBeUndefined();
			expect(signal?.aborted).toBe(true);
			expect(player.browseCopy.generation).not.toBe(copy);
			player.queue.publish(empty, operation);
			player.browseCopy.settle(copy, 'Stale copy', null);
			retry();
			deliverOldPlay();
			player.destroy();
			expect(player.replaceQueue(empty)).toBe(false);
			expect(player.browseCopy.feedback).toEqual({ status: '', fallbackUrl: null });
			fresh.media.attach(freshAudio as unknown as HTMLAudioElement);
		});
		player.destroy();
		const receipts = () => [player.queue.revision, player.media.attachmentVersion, player.browseCopy.generation];
		const retired = receipts();
		const freshCopy = fresh.browseCopy.invalidate();
		const freshRetry = fresh.media.captureShareSeek(fresh.media.beginShareInput(), target, () => true)!;
		player.destroy();
		detach();
		deliverOldPlay();
		retry();
		resolve();
		await playing;

		expect(receipts()).toEqual(retired);
		expect(player.queue.snapshot).toBe(snapshot);
		expect(player.queueAnnouncement).toBe(announcement);
		expect(oldAttachment.playing).toBe(false);
		expect(oldAudio.currentTime).toBe(0);
		expect(oldAudio.play).not.toHaveBeenCalled();
		expect(oldAudio.pause).toHaveBeenCalledOnce();
		expect(fresh.media.audio).toBe(freshAudio);
		expect(freshAudio.pause).not.toHaveBeenCalled();
		freshAudio.dispatchEvent(new Event('playing'));
		expect(fresh.media.attachment?.playing).toBe(true);
		freshRetry();
		expect(freshAudio.currentTime).toBe(45);
		fresh.browseCopy.settle(freshCopy, 'Fresh copy', null);
		expect(fresh.browseCopy.feedback.status).toBe('Fresh copy');
	} finally {
		clearMiniPlayerHint();
	}
});

test('a source-only purge retires an in-progress snapshot even with no queue publication', () => {
	const empty = createQueue([]);
	const player = createPlayerController(empty, { flush: async () => {} });
	const oldItems = [{ id: 'coral', streamUrl: '/coral' }];
	expect(player.reconcileLibrary(oldItems, () => true)).toBe(true);
	const oldSource = player.queue.sourceForQueuedPlay('coral')!;
	const operation = player.queue.begin(empty, 'replace');
	const playback = player.queue.revision;
	const published = vi.fn();
	const stop = player.queue.subscribe(published);
	published.mockClear();
	try {
		// The caller still claims the old refresh is current; the player owns a separate fence.
		expect(player.reconcileLibrary(oldItems, () => true, () => player.purgeAtAuthBoundary())).toBe(false);
		expect(published).not.toHaveBeenCalled();
		expect(player.queue.snapshot).toBe(empty);
		expect(player.queue.isCurrentOperation(operation)).toBe(false);
		expect(player.queue.isCurrent(playback)).toBe(false);
		expect(oldSource.isCurrent()).toBe(false);
		expect(player.queue.sourceForQueuedPlay('coral')).toBeNull();
		expect(player.reconcileLibrary([{ id: 'coral', streamUrl: '/fresh' }], () => true)).toBe(true);
		expect(player.queue.sourceForQueuedPlay('coral')?.streamUrl).toBe('/fresh');
		expect(oldSource.isCurrent()).toBe(false);
	} finally {
		stop();
	}
});

test.each(['direct', 'nested publication'])('auth purge retires playback before reentry (%s)', async (when) => {
	const oldQueue = createQueue([{ id: 'coral', title: 'Coral', artist: '', streamUrl: '/coral' }]);
	const { promise, resolve } = Promise.withResolvers<void>();
	const inNativePlay = when === 'direct';
	const player = createPlayerController(createQueue([]), {
		flush: () => inNativePlay ? Promise.resolve() : promise
	}, () => true);
	const oldAudio = Object.assign(new EventTarget(), {
		paused: false, ended: false, isConnected: true, getAttribute: () => '/coral',
		play: vi.fn(() => promise), pause: vi.fn(), currentTime: 30, duration: 120,
		seekable: { length: 1, start: () => 0, end: () => 120 }
	});
	const listen = vi.spyOn(oldAudio, 'addEventListener');
	expect(player.reconcileLibrary(oldQueue.tracks, () => true)).toBe(true);
	expect(player.replaceQueue(oldQueue)).toBe(true);
	const detach = player.media.attach(oldAudio as unknown as HTMLAudioElement);
	const [event, listener, options] = listen.mock.calls[0]!;
	const signal = (options as AddEventListenerOptions).signal;
	const deliverOldPlay = () => (listener as EventListener)({ type: event, currentTarget: oldAudio } as unknown as Event);
	const oldAttachment = player.media.attachment!;
	const source = player.queue.sourceForQueuedPlay('coral')!;
	const playing = player.media.playSelected(oldQueue, 0, source);
	await Promise.resolve();
	expect(oldAudio.play).toHaveBeenCalledTimes(Number(inNativePlay));
	player.media.restart();
	expect(get(player.media.seekFeedback).restartStatus).toBe('Restarted Coral.');
	const share = { trackId: 'coral', seconds: 45 };
	const shareIntent = player.media.beginShareInput();
	const retry = player.media.captureShareSeek(shareIntent, share, () => true)!;
	expect(player.media.pendingShareSeek).toMatchObject(share);
	const copy = player.browseCopy.invalidate();
	player.browseCopy.settle(copy, 'Earlier copy', null);
	player.announceQueue('Earlier announcement', true);
	const version = player.queueAnnouncement.version;
	const beforeRetire = player.media.attachmentVersion;
	const reentrantPlays: Promise<void>[] = [];
	const attemptRestore = () => {
		reentrantPlays.push(player.media.playSelected(oldQueue, 0, source));
		return player.replaceQueue(oldQueue);
	};
	const duringPause = vi.fn(() => ({
		snapshot: player.queue.snapshot,
		source: player.queue.sourceForQueuedPlay('coral'),
		share: player.media.pendingShareSeek,
		attachment: player.media.attachment,
		aborted: signal?.aborted,
		hint: readMiniPlayerHint(),
		committed: attemptRestore(),
		reconciled: player.reconcileLibrary(oldQueue.tracks, () => true)
	}));
	oldAudio.pause.mockImplementation(() => { duringPause(); });
	const duringPublication = vi.fn(attemptRestore);
	let purged = false;
	const stop = player.queue.subscribe((snapshot) => {
		if (snapshot.tracks.length === 0) duringPublication();
		else if (when === 'nested publication' && snapshot !== oldQueue && !purged) {
			purged = true;
			player.purgeAtAuthBoundary();
		}
	});
	try {
		if (when === 'direct') player.purgeAtAuthBoundary();
		else expect(player.commitQueue({ ...oldQueue }, 'move')).toBe(false);
		expect(duringPause.mock.results[0]?.value).toEqual({
			snapshot: createQueue([]), source: null, share: null, attachment: undefined,
			aborted: true, hint: null, committed: false, reconciled: false
		});
		expect(duringPublication.mock.results.map(({ value }) => value)).toEqual([false]);
		expect(player.media.attachmentVersion).toBe(beforeRetire + 1);
		expect(get(player.media.seekFeedback)).toMatchObject({ restartCanSeek: false, restartStatus: '', jumpStatus: '' });
		expect(player.browseCopy.feedback).toEqual({ status: '', fallbackUrl: null });
		expect(player.queueAnnouncement).toEqual({ text: '', version });

		const fresh = createQueue([{ ...oldQueue.tracks[0], title: 'Fresh Coral', streamUrl: '/fresh' }]);
		expect(player.reconcileLibrary(fresh.tracks, () => true)).toBe(true);
		expect(player.replaceQueue(fresh)).toBe(true);
		expect(player.media.captureShareSeek(shareIntent, share, () => true)).toBeUndefined();
		player.browseCopy.settle(copy, 'Stale copy', null);
		detach();
		retry();
		deliverOldPlay();
		resolve();
		await Promise.all([playing, ...reentrantPlays]);
		expect(oldAudio.pause).toHaveBeenCalledOnce();
		expect(oldAudio.play).toHaveBeenCalledTimes(Number(inNativePlay));
		expect(oldAudio.currentTime).toBe(0);
		expect(oldAttachment.playing).toBe(false);
		expect(player.queue.snapshot).toBe(fresh);
		expect(player.queueAnnouncement).toEqual({ text: '', version });
		expect(player.browseCopy.feedback).toEqual({ status: '', fallbackUrl: null });
		expect(readMiniPlayerHint()?.title).toBe('Fresh Coral');
	} finally {
		resolve();
		stop();
		clearMiniPlayerHint();
	}
});
