import { subscribeAuthFenceInvalidation, type AccountSession } from '../auth-fence.js';
import { subscribeLocalAuthTransition } from '../auth-transition.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { clearSignedInEmail } from '../signed-in-email.js';
import {
	browserStorage,
	clearSnapshot,
	invalidateLibraryCache,
	LIBRARY_AUTH_TRANSITION_KEY,
	type LibraryItem,
	type SnapshotStorage
} from './cache.js';
import { clearFavoritesAtAuthBoundary } from './favorites.js';
import { rowsFromLibrary } from './library-rows.js';
import { queuedRow } from './play-rows.js';
import { clearRecentFindsAtAuthBoundary } from './recent-finds.js';
import { createLibraryRefresher } from './refresh.js';

type Player = ReturnType<typeof getAppPlayer>;
type TrackLikesModule = typeof import('./library-track-likes.svelte.js');

export interface ListingAccount {
	owner: AccountSession;
	binding: string;
	/** The exact localStorage key device favorites for this account live under. */
	deviceScope?: string;
	storage: SnapshotStorage | null;
}

/**
 * One verified read of `/api/library` for a page: the rows, the account heart controls that go with
 * them, and the player's library evidence. The auth fences live in `createLibraryRefresher`; this
 * wires them to the player and to the page's lifetime. Call `start()` from onMount.
 */
export function createLibraryListing(player: Player, options: { onLoaded?: (restoredQueue: boolean) => void; onBoundary?: () => void } = {}) {
	let items = $state.raw<LibraryItem[]>([]);
	let loading = $state(true);
	let staleAt = $state<string | null>(null);
	let loadError = $state<string | null>(null);
	let unavailable = $state(false);
	let requiresSignIn = $state(false);
	let account = $state.raw<ListingAccount>();
	let trackLikes = $state.raw<ReturnType<TrackLikesModule['createLibraryTrackLikes']>>();
	let likesModule: TrackLikesModule | undefined;
	let likesLoading: Promise<void> | undefined;
	let alive = true;
	const loadLikesModule = () => (likesLoading ??= import('./library-track-likes.svelte.js').then((module) => { likesModule = module; }));

	function boundary() {
		options.onBoundary?.();
		clearSignedInEmail();
		void clearFavoritesAtAuthBoundary(browserStorage('session'), browserStorage('local'));
		clearRecentFindsAtAuthBoundary(browserStorage('session'), browserStorage('local'));
	}

	const refresher = createLibraryRefresher({
		sessionStorage: () => browserStorage('session'),
		onAccessRefused: () => { options.onBoundary?.(); player.purgeAtAuthBoundary(); },
		invalidateLibraryCache,
		onStateChange: (state, receipt) => {
			const { isCurrent, authoritative, authBoundary, runIfCurrent, sessionBinding } = receipt;
			if (!isCurrent()) return;
			if (receipt.accountSession && sessionBinding) player.bindBrowserPlayback(receipt.accountSession, sessionBinding);
			const revoked = authBoundary && !state.verificationSuspended;
			if (receipt.accountSession && sessionBinding && !revoked) {
				account = { owner: receipt.accountSession, binding: sessionBinding, deviceScope: receipt.deviceScope, storage: receipt.storageScope ?? null };
			} else if (revoked) account = undefined;
			if (sessionBinding && runIfCurrent) {
				const publish = () => {
					trackLikes ??= likesModule?.createLibraryTrackLikes();
					void trackLikes?.publish(receipt, state.items);
				};
				if (likesModule) publish();
				else void loadLikesModule().then(publish, () => {});
			} else if (revoked) trackLikes?.clear();
			else if (state.loading) {
				trackLikes?.beginRefresh();
				void loadLikesModule().catch(() => {});
			} else trackLikes?.retire();
			items = state.items;
			loading = state.loading;
			staleAt = state.staleAt;
			loadError = state.loadError;
			unavailable = state.libraryUnavailable;
			requiresSignIn = state.requiresSignIn;
			if (!revoked && (state.loading || state.items.length === 0)) {
				player.browseCopy.invalidate();
				player.media.clearShareSeek();
			}
			let restored = false;
			if (authoritative && !authBoundary && !state.libraryUnavailable) {
				const { queue, replaceQueue } = player;
				if (sessionBinding && queue.setLibraryBinding(sessionBinding)) {
					player.purgeAtAuthBoundary();
					queue.setLibraryBinding(sessionBinding);
				}
				// Whatever is already queued stays: this page's rows are not the only songs that can play.
				const reconciled = player.reconcileLibrary([...state.items, ...queue.snapshot.tracks], isCurrent);
				if (reconciled && isCurrent() && receipt.deviceScope && receipt.storageScope) {
					const catalogue = () => rowsFromLibrary(state.items).map(queuedRow);
					const next = queue.restoreLibraryQueue(receipt.storageScope, catalogue);
					if (next && isCurrent()) restored = replaceQueue(next);
				}
			}
			if (isCurrent() && authoritative && !state.loadError && !state.libraryUnavailable) options.onLoaded?.(restored);
		}
	});

	return {
		get items() { return items; },
		get loading() { return loading; },
		get staleAt() { return staleAt; },
		get loadError() { return loadError; },
		get unavailable() { return unavailable; },
		get requiresSignIn() { return requiresSignIn; },
		get account() { return account; },
		get alive() { return alive; },
		get likes() { return trackLikes; },
		refresh: () => refresher.refresh(),
		suspendVerification: refresher.suspendVerification,
		/** A page found the session replaced: re-verify. Unlike a sign-out here, device data stays. */
		sessionChanged: () => refresher.handleLocalAuthTransition(),
		handleLocalAuthTransition() { boundary(); refresher.handleLocalAuthTransition(); },
		start(): () => void {
			const onStorage = (event: StorageEvent) => {
				if (event.key === LIBRARY_AUTH_TRANSITION_KEY) boundary();
				refresher.handleAuthTransition(event);
			};
			window.addEventListener('storage', onStorage);
			const unsubscribe = subscribeLocalAuthTransition(this.handleLocalAuthTransition);
			const lifetime = new AbortController();
			subscribeAuthFenceInvalidation(() => trackLikes?.invalidate(), lifetime.signal);
			// Discard the old shared localStorage snapshot from earlier versions.
			clearSnapshot(browserStorage('local'));
			void refresher.refresh();
			return () => {
				alive = false;
				lifetime.abort();
				window.removeEventListener('storage', onStorage);
				unsubscribe();
				player.browseCopy.invalidate();
				player.media.clearShareSeek();
				refresher.dispose();
				trackLikes?.clear();
			};
		}
	};
}

export type LibraryListing = ReturnType<typeof createLibraryListing>;
