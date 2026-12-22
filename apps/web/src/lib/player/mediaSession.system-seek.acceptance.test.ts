import { describe, expect, it, vi } from 'vitest';
import {
	applyMediaSession,
	clearMediaSession,
	type ApplyMediaSessionOptions,
	type MediaMetadataInit,
	type MediaSessionHandlers,
	type MediaSessionLike
} from './mediaSession.js';
import { DEMO_TRACKS } from './queue.js';

type SeekDetails = {
	action: string;
	seekTime?: number;
	seekOffset?: number;
	fastSeek?: boolean;
};
type ActionCallback = (details: SeekDetails) => void;
type Position = { duration: number; position: number; playbackRate: number };
type PositionInput = Partial<Position>;
type SeekHandlers = MediaSessionHandlers & {
	onSeekTo: ActionCallback;
	onSeekForward: ActionCallback;
	onSeekBackward: ActionCallback;
};
type PositionOptions = ApplyMediaSessionOptions & { positionState: Position | null };

const ACTIONS = ['nexttrack', 'previoustrack', 'play', 'pause', 'seekto', 'seekforward', 'seekbackward'];
const SEEK_ACTIONS = ['seekto', 'seekforward', 'seekbackward'];

class Metadata {
	constructor(readonly init: MediaMetadataInit) {}
}

function recorder(options: { rejectAction?: string; positionApi?: 'missing' | 'throwing' } = {}) {
	const callbacks = new Map<string, ActionCallback | null>();
	const attempts: string[] = [];
	const positions: (PositionInput | null)[] = [];
	const session: MediaSessionLike & { setPositionState?: (state?: PositionInput) => void } = {
		metadata: null,
		setActionHandler(action, callback) {
			attempts.push(action);
			if (action === options.rejectAction) throw new Error('unsupported action');
			callbacks.set(action, callback);
		}
	};
	if (options.positionApi !== 'missing') {
		session.setPositionState = (state) => {
			positions.push(state && Object.keys(state).length > 0 ? { ...state } : null);
			if (options.positionApi === 'throwing') throw new Error('unsupported position state');
		};
	}
	return { session, callbacks, attempts, positions };
}

function handlers(): SeekHandlers {
	return {
		onNext: vi.fn(), onPrevious: vi.fn(), onPlay: vi.fn(), onPause: vi.fn(),
		onSeekTo: vi.fn(), onSeekForward: vi.fn(), onSeekBackward: vi.fn()
	};
}

function optionsFor(session: MediaSessionLike, positionState: Position | null = null): PositionOptions {
	return { session, positionState, MetadataCtor: Metadata, baseUrl: 'https://example.test' };
}

function fire(callbacks: Map<string, ActionCallback | null>, action: string, details = { action }) {
	const callback = callbacks.get(action);
	expect(callback, `${action} must be registered by the real adapter`).toBeTypeOf('function');
	callback?.(details);
}

describe('SYSTEM-SEEK injectable adapter', () => {
	it('MS-A01 forwards each seek action and its details to the matching consumer', () => {
		const r = recorder();
		const h = handlers();
		applyMediaSession(DEMO_TRACKS[0]!, h, optionsFor(r.session));
		const to = { action: 'seekto', seekTime: 42.25, fastSeek: true };
		const forward = { action: 'seekforward', seekOffset: 7.5 };
		const backward = { action: 'seekbackward' };
		fire(r.callbacks, 'seekto', to);
		fire(r.callbacks, 'seekforward', forward);
		fire(r.callbacks, 'seekbackward', backward);
		expect(h.onSeekTo).toHaveBeenCalledExactlyOnceWith(to);
		expect(h.onSeekForward).toHaveBeenCalledExactlyOnceWith(forward);
		expect(h.onSeekBackward).toHaveBeenCalledExactlyOnceWith(backward);
		for (const key of ['onNext', 'onPrevious', 'onPlay', 'onPause'] as const) {
			expect(h[key]).not.toHaveBeenCalled();
		}
	});

	it.each(ACTIONS)('MS-A02 isolates a browser rejecting %s from every other action', (rejected) => {
		const r = recorder({ rejectAction: rejected });
		const h = handlers();
		expect(() => applyMediaSession(DEMO_TRACKS[0]!, h, optionsFor(r.session))).not.toThrow();
		for (const action of ACTIONS.filter((name) => name !== rejected)) {
			fire(r.callbacks, action);
		}
		expect(r.session.metadata).toBeInstanceOf(Metadata);
		expect(r.attempts).toEqual(expect.arrayContaining(ACTIONS));
		expect(() => clearMediaSession(optionsFor(r.session))).not.toThrow();
		for (const action of ACTIONS.filter((name) => name !== rejected)) {
			expect(r.callbacks.get(action)).toBeNull();
		}
	});

	it('MS-A03 metadata construction failure does not strand old seek callbacks', () => {
		const r = recorder();
		const old = handlers();
		applyMediaSession(DEMO_TRACKS[0]!, old, optionsFor(r.session));
		const next = handlers();
		const options: PositionOptions = {
			...optionsFor(r.session),
			MetadataCtor: class { constructor() { throw new Error('bad artwork/metadata'); } }
		};
		expect(() => applyMediaSession(DEMO_TRACKS[1]!, next, options)).not.toThrow();
		for (const action of SEEK_ACTIONS) fire(r.callbacks, action);
		expect(next.onSeekTo).toHaveBeenCalledOnce();
		expect(next.onSeekForward).toHaveBeenCalledOnce();
		expect(next.onSeekBackward).toHaveBeenCalledOnce();
		expect(old.onSeekTo).not.toHaveBeenCalled();
		expect(r.session.metadata).toBeNull();
	});

	it.each(['empty-queue', 'teardown'] as const)('MS-A05 %s clears every handler and published position', (mode) => {
		const r = recorder();
		const options = optionsFor(r.session, { duration: 120, position: 42, playbackRate: 1.5 });
		applyMediaSession(DEMO_TRACKS[0]!, handlers(), options);
		if (mode === 'teardown') clearMediaSession(options);
		else applyMediaSession(null, handlers(), options);
		for (const action of ACTIONS) expect(r.callbacks.get(action), action).toBeNull();
		expect(r.positions.length).toBeGreaterThan(0);
		expect(r.positions.at(-1)).toBeNull();
		expect(r.session.metadata).toBeNull();
	});

	it.each([
		{ duration: 120, position: 0, playbackRate: 1 },
		{ duration: 120, position: 120, playbackRate: 1.5 },
		{ duration: 120, position: 42.25, playbackRate: 0.5 }
	])('MS-P01 publishes a valid finite snapshot %j', (state) => {
		const r = recorder();
		applyMediaSession(DEMO_TRACKS[0]!, handlers(), optionsFor(r.session, state));
		expect(r.positions.at(-1)).toEqual(state);
	});

	it.each([0, -1, NaN, Infinity, -Infinity])('MS-P02 unknown/invalid duration %s clears stale state', (duration) => {
		const r = recorder();
		applyMediaSession(DEMO_TRACKS[0]!, handlers(), optionsFor(r.session, { duration: 120, position: 10, playbackRate: 1 }));
		r.positions.push({ duration: 120, position: 10, playbackRate: 1 });
		applyMediaSession(DEMO_TRACKS[1]!, handlers(), optionsFor(r.session, { duration, position: 0, playbackRate: 1 }));
		expect(r.positions.at(-1)).toBeNull();
	});

	it('MS-P03 a throwing position API cannot break transport, metadata, or handler cleanup', () => {
		const r = recorder({ positionApi: 'throwing' });
		const h = handlers();
		const options = optionsFor(r.session, { duration: 120, position: 10, playbackRate: 1 });
		expect(() => applyMediaSession(DEMO_TRACKS[0]!, h, options)).not.toThrow();
		for (const action of ACTIONS) fire(r.callbacks, action);
		expect(r.session.metadata).toBeInstanceOf(Metadata);
		expect(r.positions).toContainEqual({ duration: 120, position: 10, playbackRate: 1 });
		expect(() => clearMediaSession(options)).not.toThrow();
		for (const action of ACTIONS) expect(r.callbacks.get(action)).toBeNull();
		expect(r.positions.at(-1)).toBeNull();
	});

	it.each([
		{ field: 'position', value: NaN },
		{ field: 'position', value: Infinity },
		{ field: 'position', value: -Infinity },
		{ field: 'position', value: -1 },
		{ field: 'position', value: 121 },
		{ field: 'playbackRate', value: 0 },
		{ field: 'playbackRate', value: -1 },
		{ field: 'playbackRate', value: NaN },
		{ field: 'playbackRate', value: Infinity },
		{ field: 'playbackRate', value: -Infinity }
	])('MS-P04 invalid $field=$value cannot publish illegal state or retain a prior track snapshot', ({ field, value }) => {
		const r = recorder();
		r.positions.push({ duration: 120, position: 10, playbackRate: 1 });
		const before = r.positions.length;
		const state = { duration: 120, position: 42, playbackRate: 1, [field]: value };
		applyMediaSession(DEMO_TRACKS[1]!, handlers(), optionsFor(r.session, state));
		expect(r.positions.length).toBeGreaterThan(before);
		for (const published of r.positions.slice(before)) {
			if (published === null) continue;
			expect(Number.isFinite(published.duration) && published.duration! > 0).toBe(true);
			expect(Number.isFinite(published.position) && published.position! >= 0 && published.position! <= published.duration!).toBe(true);
			expect(Number.isFinite(published.playbackRate) && published.playbackRate! > 0).toBe(true);
		}
	});

	it('MS-A07 unsupported whole Media Session remains a silent no-op', () => {
		expect(applyMediaSession(DEMO_TRACKS[0]!, handlers(), { session: null })).toBe(false);
		expect(clearMediaSession({ session: null })).toBe(false);
	});
});
