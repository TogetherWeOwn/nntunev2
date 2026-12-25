import { subscribeLocalAuthTransition } from '../auth-transition.js';
import { isSignInTransition } from './cache.js';
import type { LibraryRefresher } from './refresh.js';

export function mountLibraryRefresher(refresher: LibraryRefresher): () => void {
	const onStorage = (event: StorageEvent) => {
		refresher.handleAuthTransition(event);
		if (isSignInTransition(event)) void refresher.refresh();
	};
	window.addEventListener('storage', onStorage);
	const unsubscribe = subscribeLocalAuthTransition(refresher.handleLocalAuthTransition);
	void refresher.refresh();

	return () => {
		window.removeEventListener('storage', onStorage);
		unsubscribe();
		refresher.dispose();
	};
}
