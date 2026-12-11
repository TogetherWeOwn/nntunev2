import type { PlaybackElement } from './playbackElement.js';
export function seekableIncludesStart(element: PlaybackElement, matches = () => true, requirePositiveEnd = false): boolean {
	try {
		const ranges = element.seekable;
		for (let index = 0; matches() && index < ranges.length; index += 1) {
			if (!matches()) return false;
			const readStart = ranges.start;
			if (!matches()) return false;
			const start = readStart.call(ranges, index);
			if (!matches()) return false;
			const readEnd = ranges.end;
			if (!matches()) return false;
			const end = readEnd.call(ranges, index);
			if (!matches()) return false;
			if (Number.isFinite(start) && Number.isFinite(end) && start <= 0 && end >= 0 &&
				(!requirePositiveEnd || end > 0)) {
				return true;
			}
		}
	} catch {}
	return false;
}
