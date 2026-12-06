import type { PaywallModel } from './planLimit.js';

// Display plumbing for plan-limit paywalls, split from `planLimit.ts` so the
// root layout can subscribe without loading the limit parser, copy and usage
// helpers. `planLimit.ts` re-exports these names.

type PaywallListener = (model: PaywallModel) => void;

const listeners = new Set<PaywallListener>();
const withdrawals = new Set<(dimension?: string) => void>();
let pendingModel: PaywallModel | null = null;

/** Subscribe to paywall displays (root layout), and with `withdraw` to {@link withdrawPaywall}. Returns the unsubscribe. */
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

/** Close a shown or pending paywall the caller owns: any, or only one for `dimension`. */
export function withdrawPaywall(dimension?: string): void {
	if (!dimension || pendingModel?.dimension === dimension) pendingModel = null;
	for (const withdraw of withdrawals) withdraw(dimension);
}

function notifyListener(listener: PaywallListener, model: PaywallModel): void {
	try {
		listener(model);
	} catch {
		/* display is best-effort; the API error still propagates */
	}
}

/** Notify display listeners, retaining the latest model until one subscribes. */
export function showPaywall(model: PaywallModel): void {
	if (listeners.size === 0) {
		if (typeof window !== 'undefined') pendingModel = model;
		return;
	}
	for (const listener of listeners) notifyListener(listener, model);
}
