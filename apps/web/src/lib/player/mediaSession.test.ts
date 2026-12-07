import { describe, expect, it, vi } from 'vitest';
import { ARTWORK_PLACEHOLDER_SRC } from './artwork.js';
import {
	applyMediaSession,
	buildMediaMetadataInit,
	
	type MediaMetadataInit,
	type MediaSessionLike
} from './mediaSession.js';
import { DEMO_TRACKS } from './queue.js';

class FakeMetadata {
	constructor(readonly init: MediaMetadataInit) {}
}

function fakeSession() {
	const handlers = new Map<string, (() => void) | null>();
	const session: MediaSessionLike = {
		metadata: null,
		setActionHandler(action, handler) {
			handlers.set(action, handler);
		}
	};
	return { session, handlers };
}

describe('buildMediaMetadataInit', () => {

	it('reuses the artwork fallback (placeholder) when a track has no art', () => {
		// DEMO_TRACKS[0] deliberately has no artwork: resolveArtwork must
		// supply the placeholder instead of an empty MediaSession image.
		const init = buildMediaMetadataInit(DEMO_TRACKS[0]!, 'https://example.test');
		expect(init.artwork?.[0]?.src).toBe(`https://example.test${ARTWORK_PLACEHOLDER_SRC}`);
	});
});

describe('applyMediaSession', () => {
	it('sets metadata and wires OS next/prev/play/pause handlers', () => {
		const { session, handlers } = fakeSession();
		const onNext = vi.fn();
		const onPrevious = vi.fn();
		const onPlay = vi.fn();
		const onPause = vi.fn();

		const applied = applyMediaSession(DEMO_TRACKS[1]!, { onNext, onPrevious, onPlay, onPause }, {
			session,
			MetadataCtor: FakeMetadata,
			baseUrl: 'https://example.test'
		});

		expect(applied).toBe(true);
		expect(session.metadata).toBeInstanceOf(FakeMetadata);
		expect((session.metadata as FakeMetadata).init.title).toBe(DEMO_TRACKS[1]?.title);
		handlers.get('nexttrack')?.();
		handlers.get('previoustrack')?.();
		handlers.get('play')?.();
		handlers.get('pause')?.();
		expect(onNext).toHaveBeenCalledOnce();
		expect(onPrevious).toHaveBeenCalledOnce();
		expect(onPlay).toHaveBeenCalledOnce();
		expect(onPause).toHaveBeenCalledOnce();
	});

	it('reports false and throws nothing when MediaSession is unsupported', () => {
		expect(
			applyMediaSession(DEMO_TRACKS[0]!, { onNext: vi.fn(), onPrevious: vi.fn() }, { session: null })
		).toBe(false);
	});
});
