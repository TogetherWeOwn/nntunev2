export function isPresent<T>(value: T | null | undefined): value is T {
	return value != null;
}

export function formatDuration(totalSeconds: number): string {
	const whole = Math.max(0, Math.floor(totalSeconds));
	const hours = Math.floor(whole / 3600);
	const minutes = Math.floor((whole % 3600) / 60);
	const seconds = whole % 60;
	const mm = hours > 0 ? String(minutes).padStart(2, '0') : String(minutes);
	const ss = String(seconds).padStart(2, '0');
	return hours > 0 ? `${hours}:${mm}:${ss}` : `${mm}:${ss}`;
}

export interface TrackTime {
	elapsed: string;
	remaining: string | null;
	duration: string | null;
}

export function deriveTrackTime(currentTime: number, duration: number): TrackTime {
	const elapsedRaw = Number.isFinite(currentTime) ? currentTime : 0;
	const known = Number.isFinite(duration) && duration >= 0;
	const clamped = known ? Math.min(Math.max(0, elapsedRaw), duration) : elapsedRaw;
	return {
		elapsed: formatDuration(clamped),
		remaining: known ? formatDuration(duration - clamped) : null,
		duration: known ? formatDuration(duration) : null
	};
}

export function formatBytes(bytes: number): string {
	if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
	const units = ['B', 'KB', 'MB', 'GB', 'TB'];
	let index = Math.min(
		units.length - 1,
		Math.max(0, Math.floor(Math.log(bytes) / Math.log(1024)))
	);
	let rounded = Math.round((bytes / 1024 ** index) * 10) / 10;
	if (rounded >= 1024 && index < units.length - 1) {
		index += 1;
		rounded = Math.round((bytes / 1024 ** index) * 10) / 10;
	}
	return `${Number.isInteger(rounded) && index > 0 ? rounded.toFixed(0) : rounded} ${units[index]}`;
}

const wholeNumber = new Intl.NumberFormat();
const shortNumber = new Intl.NumberFormat(undefined, { notation: 'compact', maximumFractionDigits: 1 });

export const formatCount = (count: number) => wholeNumber.format(count);

export const formatCountShort = (count: number) => (count < 10_000 ? wholeNumber : shortNumber).format(count);
