import type { Component } from 'svelte';
import type { EnginePlayback } from '../engine/types.js';
import type { PlaybackElement } from '../playbackElement.js';

export type ProtectedViewProps = {
	mediaRevision: number;
	streamUrl: string;
	play: ProtectedPlay;
	attachNativeAudio: (audio: PlaybackElement) => () => void;
	notice: (message: string) => void;
};

/**
 * One protected play. A renewal takes a new key, so it swaps the playback in place and the element
 * that follows it keeps its source, position and listeners.
 */
export type ProtectedPlay = {
	readonly playId: string;
	readonly view: Component<ProtectedViewProps>;
	readonly playback: EnginePlayback;
	follow(run: (next: EnginePlayback) => void): () => void;
	replace(next: EnginePlayback): void;
	close(): void;
};

export function createProtectedPlay(playId: string, view: ProtectedPlay['view'], first: EnginePlayback, onClose: () => void): ProtectedPlay {
	let playback = first;
	let closed = false;
	const followers = new Set<(next: EnginePlayback) => void>();
	return {
		playId, view,
		get playback() { return playback; },
		follow(run) {
			followers.add(run);
			return () => { followers.delete(run); };
		},
		replace(next) {
			if (closed) return next.close();
			const previous = playback;
			playback = next;
			for (const run of followers) run(next);
			previous.close();
		},
		close() {
			if (closed) return;
			closed = true;
			followers.clear();
			playback.close();
			onClose();
		}
	};
}
