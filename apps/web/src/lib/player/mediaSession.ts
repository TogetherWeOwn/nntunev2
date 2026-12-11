import { ARTWORK_PLACEHOLDER_SRC, resolveArtwork } from './artwork.js';
import type { Track } from './queue.js';

export interface MediaArtworkInit {
	src: string;
	sizes?: string;
	type?: string;
}

export interface MediaMetadataInit {
	title?: string;
	artist?: string;
	album?: string;
	artwork?: MediaArtworkInit[];
}

export interface MediaSessionSeekDetails {
	action: string;
	seekTime?: number;
	seekOffset?: number;
	fastSeek?: boolean;
}

export interface MediaSessionPosition {
	duration: number;
	position: number;
	playbackRate: number;
}

type ActionHandler = (details?: MediaSessionSeekDetails) => void;

export interface MediaSessionLike {
	metadata: unknown;
	setActionHandler(action: string, handler: ActionHandler | null): void;
	setPositionState?(state?: MediaSessionPosition): void;
}

export interface MediaSessionHandlers {
	onNext?: () => void;
	onPrevious?: () => void;
	onPlay?: () => void;
	onPause?: () => void;
	onSeekTo?: (details: MediaSessionSeekDetails) => void;
	onSeekForward?: (details: MediaSessionSeekDetails) => void;
	onSeekBackward?: (details: MediaSessionSeekDetails) => void;
}

export interface ApplyMediaSessionOptions {
	session?: MediaSessionLike | null;
	MetadataCtor?: new (init: MediaMetadataInit) => unknown;
	baseUrl?: string;
	positionState?: MediaSessionPosition | null;
}

const ARTWORK_SIZES = '512x512';

function absolutizeArtworkSrc(src: string, baseUrl: string): string {
	try {
		return new URL(src, baseUrl).toString();
	} catch {
		try {
			return new URL(ARTWORK_PLACEHOLDER_SRC, baseUrl).toString();
		} catch {
			return ARTWORK_PLACEHOLDER_SRC;
		}
	}
}

export function buildMediaMetadataInit(track: Track, baseUrl: string): MediaMetadataInit {
	const resolved = resolveArtwork(track.artworkUrl ?? null, { alt: `${track.title} artwork` });
	const src = absolutizeArtworkSrc(resolved.src, baseUrl);
	return {
		title: track.title,
		artist: track.artist,
		...(track.album ? { album: track.album } : {}),
		artwork: [{ src, sizes: ARTWORK_SIZES }]
	};
}

export function getMediaSession(): MediaSessionLike | null {
	if (typeof navigator === 'undefined') return null;
	try {
		return (navigator.mediaSession as unknown as MediaSessionLike | undefined) ?? null;
	} catch {
		return null;
	}
}

function defaultMetadataCtor(): (new (init: MediaMetadataInit) => unknown) | null {
	if (typeof MediaMetadata === 'undefined') return null;
	return MediaMetadata as unknown as new (init: MediaMetadataInit) => unknown;
}

function setHandler(
	session: MediaSessionLike,
	action: string,
	handler: ActionHandler | null | undefined
): void {
	try {
		session.setActionHandler(action, handler ?? null);
	} catch {
		// Some engines throw for unknown actions; one bad action must not
		// take down the rest of the transport wiring.
	}
}

const SEEK_HANDLERS = [
	['seekto', 'onSeekTo'],
	['seekforward', 'onSeekForward'],
	['seekbackward', 'onSeekBackward']
] as const;
const seekingSessions = new WeakSet<MediaSessionLike>();

export function setSeekHandlers(session: MediaSessionLike, handlers?: MediaSessionHandlers): void {
	if (!seekingSessions.has(session) && !SEEK_HANDLERS.some(([, key]) => handlers?.[key])) return;
	seekingSessions.add(session);
	for (const [action, key] of SEEK_HANDLERS) {
		const callback = handlers?.[key];
		setHandler(session, action, callback ? (details = { action }) => callback(details) : null);
	}
}

export function setMediaSessionPosition(
	state: MediaSessionPosition | null,
	options: Pick<ApplyMediaSessionOptions, 'session'> = {}
): void {
	const session = options.session === undefined ? getMediaSession() : options.session;
	if (session === null) return;
	const valid =
		state !== null &&
		Number.isFinite(state.duration) && state.duration > 0 &&
		Number.isFinite(state.position) && state.position >= 0 && state.position <= state.duration &&
		Number.isFinite(state.playbackRate) && state.playbackRate > 0;
	try {
		session.setPositionState?.(valid ? state : undefined);
	} catch {}
}

/** Media Session handlers outlive the page component that set them, so clear them on player teardown. */
export function clearMediaSession(options: ApplyMediaSessionOptions = {}): boolean {
	return applyMediaSession(null, {}, options);
}

export function applyMediaSession(
	track: Track | null,
	handlers: MediaSessionHandlers,
	options: ApplyMediaSessionOptions = {}
): boolean {
	const session = options.session === undefined ? getMediaSession() : options.session;
	if (session === null) return false;

	if (track === null) {
		try {
			session.metadata = null;
		} catch {}
		setHandler(session, 'nexttrack', null);
		setHandler(session, 'previoustrack', null);
		setHandler(session, 'play', null);
		setHandler(session, 'pause', null);
		setSeekHandlers(session);
		setMediaSessionPosition(null, { session });
		return true;
	}

	setHandler(session, 'nexttrack', handlers.onNext);
	setHandler(session, 'previoustrack', handlers.onPrevious);
	setHandler(session, 'play', handlers.onPlay);
	setHandler(session, 'pause', handlers.onPause);
	setSeekHandlers(session, handlers);
	setMediaSessionPosition(options.positionState ?? null, { session });
	const MetadataCtor = options.MetadataCtor ?? defaultMetadataCtor();
	if (MetadataCtor !== null) {
		const baseUrl =
			options.baseUrl ?? (typeof location === 'undefined' ? 'http://localhost' : location.origin);
		try {
			session.metadata = new MetadataCtor(buildMediaMetadataInit(track, baseUrl));
		} catch {
			try {
				session.metadata = null;
			} catch {}
		}
	}
	return true;
}
