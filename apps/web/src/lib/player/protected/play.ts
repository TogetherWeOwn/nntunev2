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

export type ProtectedPlay = {
	readonly playId: string;
	readonly view: Component<ProtectedViewProps>;
	readonly playback: EnginePlayback;
	/** Whether a start is under way. If it fails, the playback gets 'released'. */
	readonly startPending: boolean;
	follow(run: (next: EnginePlayback | null) => void): () => void;
	replace(next: EnginePlayback): void;
	close(): void;
};

export function createProtectedPlay(playId: string, view: ProtectedPlay['view'], first: EnginePlayback, onClose: () => void, isStarting: () => boolean = () => false): ProtectedPlay {
	let playback = first;
	let closed = false;
	const followers = new Set<(next: EnginePlayback | null) => void>();
	return {
		playId, view,
		get playback() { return playback; },
		get startPending() { return isStarting(); },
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
			for (const run of followers) run(null);
			followers.clear();
			playback.close();
			onClose();
		}
	};
}
