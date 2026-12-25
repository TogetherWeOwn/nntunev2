import { subscribeAuthFenceInvalidation, type AccountSession } from '../auth-fence.js';
import { subscribeLocalAuthTransition } from '../auth-transition.js';
import { listener, type ListenerOwner, type Owned } from '../listener/index.svelte.js';
import type { getAppPlayer } from '../player/appPlayerContext.js';
import { clearSignedInEmail } from '../signed-in-email.js';
import {
	browserStorage,
	clearSnapshot,
	invalidateLibraryCache,
	isAuthTransitionEvent,
	isSignInTransition,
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
const legacyFixture = () => import.meta.env.MODE === 'test' || import.meta.env.MODE === 'browser-fixtures';

export interface ListingAccount {
	owner: AccountSession;
	binding: string;
	deviceScope?: string;
	storage: SnapshotStorage | null;
}

export function createLibraryListing(player: Player, options: { onLoaded?: (restoredQueue: boolean) => void; onBoundary?: () => void } = {}) {
	let items = $state.raw<LibraryItem[]>([]);
	let loading = $state(true);
	let staleAt = $state<string | null>(null);
	let loadError = $state<string | null>(null);
	let unavailable = $state(false);
	let requiresSignIn = $state(false);
	let account = $state.raw<ListingAccount>();
	let accountOwner = $state.raw<ListenerOwner>();
	let trackLikes = $state.raw<ReturnType<TrackLikesModule['createLibraryTrackLikes']>>();
	let likesModule: TrackLikesModule | undefined;
	let likesLoading: Promise<void> | undefined;
	let alive = true;
	const loadLikesModule = () => (likesLoading ??= import('./library-track-likes.svelte.js').then((module) => { likesModule = module; }));

	const ownedItems = $derived<Owned<LibraryItem>[]>(accountOwner ? accountOwner.ownAll(items) : []);

	function boundary() {
		options.onBoundary?.();
		clearSignedInEmail();
		void clearFavoritesAtAuthBoundary(browserStorage('session'), browserStorage('local'));
		clearRecentFindsAtAuthBoundary(browserStorage('session'), browserStorage('local'));
	}

	function recoverStaleOwner() {
		if (!alive) return;
		account = undefined;
		accountOwner = undefined;
		boundary();
		refresher.handleLocalAuthTransition();
		if (!listener.current) player.purgeAtAuthBoundary();
		void refresher.refresh();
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
				accountOwner = listener.fromSession(receipt.accountSession);
			} else if (revoked) {
				account = undefined;
				accountOwner = undefined;
			} else if (!authBoundary && !state.loading && !state.libraryUnavailable && legacyFixture()) {
				if (!accountOwner?.isCurrent()) accountOwner = listener.fixtureOwner();
			}
			if (sessionBinding && runIfCurrent) {
				const publish = () => {
					trackLikes ??= likesModule?.createLibraryTrackLikes(undefined, recoverStaleOwner);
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
		get ownedItems() { return ownedItems; },
		get owner() { return accountOwner; },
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
		sessionChanged: () => refresher.handleLocalAuthTransition(),
		handleLocalAuthTransition() { boundary(); refresher.handleLocalAuthTransition(); },
		start(): () => void {
			const onStorage = (event: StorageEvent) => {
				if (isAuthTransitionEvent(event)) boundary();
				refresher.handleAuthTransition(event);
				if (isSignInTransition(event) && alive) void refresher.refresh();
			};
			window.addEventListener('storage', onStorage);
			const unsubscribe = subscribeLocalAuthTransition(this.handleLocalAuthTransition);
			const offStale = listener.onStalePress((stale) => {
				if (stale !== accountOwner) return;
				recoverStaleOwner();
			});
			const offSwitch = listener.onSwitch((reason, retired) => {
				if ((reason === 'stale' || reason === 'expired') && retired && retired === accountOwner) {
					recoverStaleOwner();
				}
			});
			const lifetime = new AbortController();
			subscribeAuthFenceInvalidation(() => trackLikes?.invalidate(), lifetime.signal);
			clearSnapshot(browserStorage('local'));
			void refresher.refresh();
			return () => {
				alive = false;
				lifetime.abort();
				offStale();
				offSwitch();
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
