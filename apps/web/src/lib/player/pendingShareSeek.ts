import { SEEK_READBACK_TOLERANCE } from './absoluteSeek.js';
import type { PlaybackElement } from './playbackElement.js';
import { isShareTimestamp, type ShareTarget } from './shareTimestamp.js';

export type PositionTarget = ShareTarget & { restore?: boolean };
export type ShareSeekTarget = PositionTarget & { streamUrl: string };
type Pending = ShareSeekTarget & {
	appliedSeconds: number | null;
	clampOnly?: boolean;
	capture: (element: PlaybackElement) => Receipt;
};
type Receipt = { isCurrent: () => boolean; cancelResume?: () => void };

export function createPendingShareSeek() {
	let pending: Pending | null = null;
	let revision = 0;
	let writing = false;
	function clear() { pending = null; revision += 1; }
	return {
		get current(): Readonly<Omit<Pending, 'capture'>> | null { return pending; },
		get revision() { return revision; },
		set(target: ShareSeekTarget, capture: Pending['capture']) {
			pending = isShareTimestamp(target.seconds) ? { ...target, capture, appliedSeconds: null } : null;
			return ++revision;
		},
		clear,
		supersede(trackId: string, source: string) {
			if (pending?.trackId === trackId && pending.streamUrl === source) clear();
		},
		apply(element: PlaybackElement | undefined | null, expectedRevision = revision, hasRetry?: () => boolean) {
			const target = pending;
			if (!target || !element || expectedRevision !== revision) return;
			try {
				const receipt = target.capture(element);
				const current = () => pending === target && revision === expectedRevision &&
					receipt.isCurrent() && pending === target && revision === expectedRevision;
				if (!current()) return;
				const duration = element.duration;
				if (!current()) return;
				const known = Number.isFinite(duration) && duration >= 0;
				const seconds = known ? Math.min(target.seconds, duration) : target.seconds;
				if (target.clampOnly && seconds === target.seconds) {
					if (known) clear();
					return;
				}
				receipt.cancelResume?.();
				if (!current()) return;
				target.appliedSeconds = seconds;
				writing = true;
				try { element.currentTime = seconds; } finally { writing = false; }
				if (known && current() && !hasRetry?.()) clear();
			} catch {}
		},
		observeSeeking(element: PlaybackElement) {
			const target = pending, expectedRevision = revision;
			if (writing || !target || target.appliedSeconds == null) return;
			try {
				const receipt = target.capture(element);
				const current = () => pending === target && revision === expectedRevision &&
					receipt.isCurrent() && pending === target && revision === expectedRevision;
				if (!current()) return;
				const position = element.currentTime;
				if (!current() || position === target.appliedSeconds) return;
				if (target.restore || !Number.isFinite(position) ||
					Math.abs(position - target.appliedSeconds) > SEEK_READBACK_TOLERANCE) return clear();
				target.clampOnly = true;
			} catch {}
		}
	};
}
