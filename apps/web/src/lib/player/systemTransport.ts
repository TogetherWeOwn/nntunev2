import type { PlaybackElement } from './playbackElement.js';
import type { Readable } from 'svelte/store';
import { displayArtist, displayTitle } from '../library/order.js';
import {
	applyMediaSession, clearMediaSession, getMediaSession, setMediaSessionPosition, type MediaSessionHandlers
} from './mediaSession.js';
import type { QueueState, Track } from './queue.js';
import { bindSystemSeek, type SystemSeekOwner } from './systemSeek.js';

export function bindSystemTransport(
	queue: Readable<QueueState>,
	audio: PlaybackElement,
	readTrack: () => Track | null,
	{ playCurrent, pauseCurrent, onNext, onPrevious }: Pick<MediaSessionHandlers, 'onNext' | 'onPrevious'> & {
		playCurrent: () => Promise<void>; pauseCurrent: () => void;
	},
	signal: AbortSignal, seekOwner: SystemSeekOwner
): void {
	const session = getMediaSession();
	if (!session || signal.aborted) return;
	const options = { session };
	const guard = (action: () => void) => () => {
		// Unregistering cannot recall a callback already queued by the OS.
		if (!signal.aborted && readTrack()) action();
	};
	const handlers = {
		onPlay: guard(() => void playCurrent()),
		// A tab that missed an account switch has no current track but still plays this audio.
		onPause: () => { if (!signal.aborted) pauseCurrent(); },
		onNext: onNext && guard(onNext), onPrevious: onPrevious && guard(onPrevious)
	};
	let published: Track | null = null;
	let unsubscribe: (() => void) | undefined;
	signal.addEventListener('abort', () => {
		unsubscribe?.();
		if (published) clearMediaSession(options);
	}, { once: true });
	function readPosition(track: Track) {
		const state = !audio.error && audio.readyState >= audio.HAVE_METADATA ? {
			duration: audio.duration, position: audio.currentTime, playbackRate: audio.playbackRate
		} : null;
		return readTrack() === track && !signal.aborted ? state : undefined;
	}
	function observePosition(event: Event): void {
		if (signal.aborted || event.target !== audio) return;
		const track = readTrack();
		if (!track || track !== published) return;
		const state = readPosition(track);
		if (state !== undefined) setMediaSessionPosition(state, options);
	}
	for (const type of ['loadedmetadata', 'durationchange', 'timeupdate', 'seeking', 'seeked',
		'ratechange', 'playing', 'pause', 'ended', 'emptied', 'error']) {
		audio.addEventListener(type, observePosition, { signal });
	}
	let systemSeek: ReturnType<typeof bindSystemSeek> | undefined;
	unsubscribe = queue.subscribe(() => {
		systemSeek?.refresh();
		if (signal.aborted) return;
		const track = readTrack();
		if (!track) {
			if (published && !signal.aborted) setMediaSessionPosition(null, options);
			return;
		}
		if (track === published) return;
		const positionState = readPosition(track);
		if (positionState === undefined) return;
		published = track;
		systemSeek ??= bindSystemSeek(session, seekOwner, signal);
		if (signal.aborted) return;
		applyMediaSession({ ...track, title: displayTitle(track), artist: displayArtist(track) ?? '', artworkUrl: null },
			{ ...handlers, ...systemSeek.handlers }, { ...options, positionState });
	});
	if (signal.aborted) unsubscribe();
}
