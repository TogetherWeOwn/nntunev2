let playlistClick: ((event: MouseEvent) => void) | undefined;

export function observePlaylistClick(listener: (event: MouseEvent) => void) {
	playlistClick = listener;
	return () => { if (playlistClick === listener) playlistClick = undefined; };
}

export function init() {
	// Listen after body handlers can cancel, but before Kit prevents the default and waits for paint.
	document.documentElement.addEventListener('click', (event) => playlistClick?.(event));
}
