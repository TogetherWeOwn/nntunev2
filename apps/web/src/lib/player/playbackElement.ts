export type PlaybackElement = EventTarget & Pick<HTMLAudioElement,
	'currentTime' | 'duration' | 'paused' | 'ended' | 'seeking' | 'seekable' | 'played' | 'buffered' | 'readyState' |
	'HAVE_METADATA' | 'error' | 'volume' | 'muted' | 'playbackRate' | 'isConnected' | 'play' | 'pause' | 'load' | 'getAttribute'> & {
	readonly selfRendered?: true;
};

export const isNativeAudio = (audio: PlaybackElement): audio is HTMLAudioElement => audio.selfRendered !== true;
