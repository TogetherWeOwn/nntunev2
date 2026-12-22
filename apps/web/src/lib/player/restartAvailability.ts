import type { PlaybackElement } from './playbackElement.js';
import { seekableIncludesStart } from './seekableIncludesStart.js';

export function restartIsAvailable(element: PlaybackElement, matches = () => true): boolean {
	try {
		return (
			Number.isFinite(element.duration) && matches() &&
			element.duration > 0 && matches() &&
			Number.isFinite(element.currentTime) && matches() &&
			seekableIncludesStart(element, matches, true)
		);
	} catch {
		return false;
	}
}
