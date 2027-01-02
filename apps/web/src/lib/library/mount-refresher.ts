import { subscribeLocalAuthTransition } from '../auth-transition.js';
import { listener } from '../listener/index.svelte.js';
import { isSignInTransition } from './cache.js';
import type { LibraryRefresher } from './refresh.js';

export function mountLibraryRefresher(refresher: LibraryRefresher, onTransition?: (event: StorageEvent) => void): () => void {
	const onStorage = (event: StorageEvent) => {
		if (onTransition) return onTransition(event);
		refresher.handleAuthTransition(event);
		if (isSignInTransition(event)) void refresher.refresh();
	};
	window.addEventListener('storage', onStorage);
	const unsubscribe = subscribeLocalAuthTransition(refresher.handleLocalAuthTransition);
	const offSwitch = listener.onSwitch((reason) => {
		if (reason === 'stale') {
			refresher.handleLocalAuthTransition();
			void refresher.refresh();
		}
	});
	void refresher.refresh();

	return () => {
		window.removeEventListener('storage', onStorage);
		unsubscribe();
		offSwitch();
		refresher.dispose();
	};
}
