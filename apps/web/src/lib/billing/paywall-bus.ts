import type { PaywallModel } from './planLimit.js';

export const PLAYER_PAYWALL = Symbol('player paywall');
type PaywallScope = string | typeof PLAYER_PAYWALL;

type PaywallListener = (model: PaywallModel) => void;

const listeners = new Set<PaywallListener>();
const withdrawals = new Set<(scope?: PaywallScope) => void>();
let pendingModel: PaywallModel | null = null;

export function onPaywall(
	listener: PaywallListener,
	withdraw?: (scope?: PaywallScope) => void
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

export function canReplacePaywall(model: PaywallModel, current: PaywallModel | null): boolean {
	return !model.playerOwned || !current || !!current.playerOwned;
}

export function matchesPaywallScope(model: PaywallModel | null, scope?: PaywallScope): boolean {
	if (scope === PLAYER_PAYWALL) return !!model?.playerOwned;
	return !scope || model?.dimension === scope;
}

export function withdrawPaywall(scope?: PaywallScope): void {
	if (matchesPaywallScope(pendingModel, scope)) pendingModel = null;
	for (const withdraw of withdrawals) withdraw(scope);
}

function notifyListener(listener: PaywallListener, model: PaywallModel): void {
	try {
		listener(model);
	} catch {}
}

export function showPaywall(model: PaywallModel): void {
	if (listeners.size === 0) {
		if (typeof window !== 'undefined' && canReplacePaywall(model, pendingModel)) pendingModel = model;
		return;
	}
	for (const listener of listeners) notifyListener(listener, model);
}
