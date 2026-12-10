/** What the player drives on an audio source: a real `<audio>` element, or the protected engine's stand-in. */
export type PlaybackElement = EventTarget & Pick<HTMLAudioElement,
	'currentTime' | 'duration' | 'paused' | 'ended' | 'seeking' | 'seekable' | 'played' | 'buffered' | 'readyState' |
	'HAVE_METADATA' | 'error' | 'volume' | 'muted' | 'playbackRate' | 'isConnected' | 'play' | 'pause' | 'load' | 'getAttribute'> & {
	/** Set by sources that render their own sound, so the page's Web Audio graph and crossfade never capture them. */
	readonly selfRendered?: true;
};

export const isNativeAudio = (audio: PlaybackElement): audio is HTMLAudioElement => audio.selfRendered !== true;
