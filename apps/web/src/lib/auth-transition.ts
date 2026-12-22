export type LocalAuthTransitionListener = () => void;

const listeners = new Map<LocalAuthTransitionListener, symbol>();

export function subscribeLocalAuthTransition(
	listener: LocalAuthTransitionListener
): () => void {
	let subscription: symbol | undefined;
	try {
		subscription = listeners.get(listener) ?? Symbol();
		listeners.set(listener, subscription);
	} catch {}
	let unsubscribed = false;
	return () => {
		if (unsubscribed) return;
		unsubscribed = true;
		try {
			if (listeners.get(listener) === subscription) listeners.delete(listener);
		} catch {}
	};
}

export function notifyLocalAuthTransition(): void {
	let snapshot: Array<[LocalAuthTransitionListener, symbol]>;
	try {
		snapshot = [...listeners];
	} catch {
		return;
	}
	for (const [listener, subscription] of snapshot) {
		try {
			if (listeners.get(listener) === subscription) listener();
		} catch {}
	}
}
