import type { PaywallModel } from './planLimit.js';

type PaywallListener = (model: PaywallModel) => void;

const listeners = new Set<PaywallListener>();
const withdrawals = new Set<(dimension?: string) => void>();
let pendingModel: PaywallModel | null = null;

export function onPaywall(
	listener: PaywallListener,
	withdraw?: (dimension?: string) => void
): () => void {
	listeners.add(listener);
	if (withdraw) withdrawals.add(withdraw);
	if (pendingModel !== null) {
		const pending = pendingModel;
		pendingModel = null;
		notifyListener(listener, pending);
	}
	return () => {
		listeners.delete(listener);
		if (withdraw) withdrawals.delete(withdraw);
	};
}

export function withdrawPaywall(dimension?: string): void {
	if (!dimension || pendingModel?.dimension === dimension) pendingModel = null;
	for (const withdraw of withdrawals) withdraw(dimension);
}

function notifyListener(listener: PaywallListener, model: PaywallModel): void {
	try {
		listener(model);
	} catch {}
}

export function showPaywall(model: PaywallModel): void {
	if (listeners.size === 0) {
		if (typeof window !== 'undefined') pendingModel = model;
		return;
	}
	for (const listener of listeners) notifyListener(listener, model);
}
