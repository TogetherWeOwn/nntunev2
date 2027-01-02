export type PlaybackElement = EventTarget & Pick<HTMLAudioElement,
	'currentTime' | 'duration' | 'paused' | 'ended' | 'seeking' | 'seekable' | 'played' | 'buffered' | 'readyState' |
	'HAVE_METADATA' | 'error' | 'volume' | 'muted' | 'playbackRate' | 'isConnected' | 'play' | 'load' | 'getAttribute'> & {
	/** Protected audio returns the queued notification for this pause. */
	pause(): Event | void;
	readonly selfRendered?: true;
};

export const isNativeAudio = (audio: PlaybackElement): audio is HTMLAudioElement => audio.selfRendered !== true;
