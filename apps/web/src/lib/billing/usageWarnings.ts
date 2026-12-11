import { isNonNegativeFiniteNumber, isUsagePeriod } from './usage';

export const WARNING_THRESHOLDS = [80, 95] as const;

export type WarningThreshold = (typeof WARNING_THRESHOLDS)[number];

const KEY_PREFIX = 'nntune:usage-warning';

function keyFor(period: string, threshold: WarningThreshold): string {
	return `${KEY_PREFIX}:${period}:${threshold}`;
}

export interface WarningStorage {
	getItem(key: string): string | null;
	setItem(key: string, value: string): void;
}

export interface ClearableWarningStorage extends WarningStorage {
	removeItem(key: string): void;
	key(index: number): string | null;
	readonly length: number;
}

function defaultStorage(): WarningStorage | null {
	try {
		if (typeof localStorage === 'undefined') return null;
		return localStorage;
	} catch {
		return null;
	}
}

export function pendingUsageWarnings(
	period: string,
	streamFraction: number,
	storage: WarningStorage | null = defaultStorage()
): WarningThreshold[] {
	if (!isUsagePeriod(period) || !isNonNegativeFiniteNumber(streamFraction) || !storage) return [];
	const pending: WarningThreshold[] = [];
	for (const threshold of WARNING_THRESHOLDS) {
		if (streamFraction < threshold / 100) continue;
		try {
			if (storage.getItem(keyFor(period, threshold)) === null) pending.push(threshold);
		} catch {}
	}
	return pending;
}

export function clearUsageWarnings(
	storage: ClearableWarningStorage | null = defaultStorage() as ClearableWarningStorage | null
): void {
	if (!storage) return;
	try {
		const doomed: string[] = [];
		for (let i = 0; i < storage.length; i++) {
			const key = storage.key(i);
			if (key !== null && key.startsWith(`${KEY_PREFIX}:`)) doomed.push(key);
		}
		for (const key of doomed) storage.removeItem(key);
	} catch {}
}

export function markUsageWarningsShown(
	period: string,
	thresholds: readonly WarningThreshold[],
	storage: WarningStorage | null = defaultStorage()
): void {
	if (!isUsagePeriod(period) || !storage) return;
	for (const threshold of thresholds) {
		if (!WARNING_THRESHOLDS.includes(threshold)) continue;
		try {
			storage.setItem(keyFor(period, threshold), '1');
		} catch {}
	}
}
