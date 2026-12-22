export interface AudioLike {
	play(): Promise<void> | void;
	pause(): void;
	load(): void;
	getAttribute(name: string): string | null;
	readonly paused?: boolean;
	addEventListener?: EventTarget['addEventListener'];
	removeEventListener?: EventTarget['removeEventListener'];
}

export interface PlaybackDeps {
	audio: () => AudioLike | null | undefined;
	flush: () => Promise<void>;
	onPlaybackFailure?: () => void;
	onPlaybackStarted?: () => void;
	onBufferingChange?: (buffering: boolean) => void;
}

export interface Playback {
	observe(element: AudioLike): () => void;
	play(): Promise<void>;
	pause(): void;
	unload(): Promise<void>;
}

export function createPlayback({
	audio,
	flush,
	onPlaybackFailure,
	onPlaybackStarted,
	onBufferingChange
}: PlaybackDeps): Playback {
	let latestIntent = 0;
	let latestSourceIntent = 0;
	let intended = false;
	let hasPlayed = false;
	let buffering = false;
	let observed: AudioLike | undefined;
	let release = () => {};

	function setBuffering(value: boolean): void {
		if (buffering === value) return;
		buffering = value;
		onBufferingChange?.(value);
	}

	function reset(): void {
		intended = false;
		hasPlayed = false;
		setBuffering(false);
	}

	function observe(element: AudioLike): () => void {
		if (observed === element) return release;
		release();
		reset();
		observed = element;
		const source = element.getAttribute('src');
		const isCurrent = () => release === cleanup && observed === element && element === audio() &&
			element.getAttribute('src') === source;
		const canPlay = () => isCurrent() && element.paused !== true;
		const onPlay = () => {
			if (canPlay()) intended = true;
		};
		const onPlaying = () => {
			if (!intended || !canPlay()) return;
			hasPlayed = true;
			setBuffering(false);
		};
		const onWaiting = () => {
			if (intended && hasPlayed && canPlay()) setBuffering(true);
		};
		const onStop = () => {
			if (!isCurrent() || !intended) return;
			++latestIntent;
			reset();
		};
		// A stalled download can still have audible buffered data. Only waiting
		// after a playing event signals interruption; no timer or recovery action.
		const listeners: [string, EventListener][] = [
			['play', onPlay], ['playing', onPlaying], ['waiting', onWaiting],
			['pause', onStop], ['ended', onStop], ['error', onStop]
		];
		if (element.addEventListener && element.removeEventListener) {
			for (const [name, listener] of listeners) element.addEventListener(name, listener);
		}
		const cleanup = () => {
			for (const [name, listener] of listeners) element.removeEventListener?.(name, listener);
			if (release !== cleanup || observed !== element) return;
			observed = undefined;
			reset();
		};
		release = cleanup;
		return cleanup;
	}

	return {
		observe,
		async play() {
			const intent = ++latestIntent;
			++latestSourceIntent;
			reset();
			// play() before the flush targets the old source, and the src swap
			// that follows aborts it: the new track would load silent.
			await flush();
			if (intent !== latestIntent) return;
			const element = audio();
			if (!element) return;
			const source = element.getAttribute('src');
			const receipt = observe(element);
			const isCurrent = () => intent === latestIntent && receipt === release &&
				observed === element && element === audio() && element.getAttribute('src') === source;
			intended = true;
			try {
				await element.play();
			} catch {
				if (isCurrent()) {
					reset();
					onPlaybackFailure?.();
				}
				return;
			}
			if (isCurrent()) onPlaybackStarted?.();
		},
		pause() {
			++latestIntent;
			reset();
			audio()?.pause();
		},
		async unload() {
			++latestIntent;
			const sourceIntent = ++latestSourceIntent;
			release();
			audio()?.pause();
			// Removing `src` does not stop a loaded element; load() on the
			// emptied element releases it. Needs the flush so `src` is gone first.
			await flush();
			if (sourceIntent !== latestSourceIntent) return;
			audio()?.load();
		}
	};
}

export function endedForCurrent(audio: AudioLike, currentStreamUrl: string | undefined): boolean {
	return currentStreamUrl !== undefined && audio.getAttribute('src') === currentStreamUrl;
}
