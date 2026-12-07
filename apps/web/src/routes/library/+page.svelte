<script lang="ts">
	import { libraryArt } from '#lib/library/art.js';
	import { onMount, tick } from 'svelte';
	import { afterNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import { PUBLIC_BROWSER_PLAYBACK } from '$app/env/public';
	import { buildShareQuery, resolveShareTarget } from '#lib/player/shareTimestamp.js';
	import { createQueueShare } from '#lib/player/queueShare.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import type { FavoriteWrite } from '#lib/player/currentTrackFavorite.svelte.js';
	import { createFavoritesExport } from './favoritesExport.js';
	import { projectInteractionIds, survivingInteractionIds } from './interactionSelection.js';
	import { selectedRowRecoveryIds } from './selectedRowRecovery.js';
	import { memberAlbums } from '#lib/library/member-albums.js';
	import Icon from '#lib/design/Icon.svelte';
	import CreatePlaylistDialog, { openCreatePlaylist } from '#lib/library/CreatePlaylistDialog.svelte';
	import type { CollectionFilter } from '#lib/library/collections.js';
	import {
		browserStorage,
		clearSnapshot,
		invalidateLibraryCache,
		libraryItemKey,
		LIBRARY_AUTH_TRANSITION_KEY,
		staleLabel,
		type LibraryItem
	} from '#lib/library/cache.js';
	import { subscribeAuthFenceInvalidation } from '#lib/auth-fence.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import {
		clearFavoritesAtAuthBoundary,
		favoritesKey,
		loadFavorites,
		selectFavoriteItems,
		updateStoredFavorites
	} from '#lib/library/favorites.js';
	import {
		clearRecentFindsAtAuthBoundary,
		loadRecentFinds,
		recordRecentFind,
		saveRecentFinds
	} from '#lib/library/recent-finds.js';
	import { moveFavoriteId, type FavoriteMoveDirection } from '#lib/library/favorites-order.js';
	import { createLibraryRefresher, type LibraryRefreshUpdate } from '#lib/library/refresh.js';
	import { SNOOZE_DAYS } from '#lib/library/taste.js';
	import {
		displayArtist,
		displayTitle,
		orderLibraryItems,
		shortTitle,
		type LibraryOrder
	} from '#lib/library/order.js';
	import { filterLibraryItems, type FindScope } from '#lib/library/filter.js';
	import { groupLibraryItems } from '#lib/library/group.js';
	import { libraryTabTitle } from '#lib/library/tab-title.js';
	import { resolveStreamUrl } from '#lib/library/stream-url.js';
	import {
		appendResultLabel,
		appendSelection,
		clearSelection,
		createSelection,
		hiddenSelectedCount,
		pruneSelection,
		selectAllDisplayed,
		selectRange,
		selectSelectedItems,
		selectionCountLabel,
		toggleSelected
	} from '#lib/library/selection.js';
	import { clearSignedInEmail } from '#lib/signed-in-email.js';
	import type PlayerQueue from '#lib/player/PlayerQueue.svelte';
	import QueueFilter from '#lib/player/QueueFilter.svelte';
	import ShuffleUpcoming from '#lib/player/ShuffleUpcoming.svelte';
	import Artwork from '#lib/player/Artwork.svelte';
	import LibraryQueueHost from './LibraryQueueHost.svelte';
	import type ContextMenu from '#lib/interactions/ContextMenu.svelte';
	import { contextMenu, menuAt, unavailablePlaylistAction, type MenuRequest, type MenuAction } from '#lib/interactions/context-menu.js';
	import { activeTrackDrag, droppedTrackDrag, startTrackDrag, endTrackDrag } from '#lib/interactions/track-drag.js';
	import {
		addTrack,
		clearUpcoming,
		createQueue,
		currentTrack as queueCurrentTrack,
		keepCurrentAndUpcoming,
		insertTracks,
		insertTracksNext,
		playNext,
		removeTrack,
		selectTrack as selectQueueIndex,
		shuffleUpcoming,
		type QueueState,
		type Track
	} from '#lib/player/queue.js';

	type Density = 'comfortable' | 'compact';
	const DENSITY_KEY = 'nntune:density:v1';
	let density = $state<Density>('comfortable');
	const libraryTypes = [
		['tracks', 'Tracks'], ['all', 'All collections'], ['albums', 'Albums'], ['artists', 'Artists']
	] as const;
	let collectionFilter = $state<CollectionFilter | 'tracks' | 'saved-albums'>('tracks');
	let albumQuery = $state('');
	let queueHost = $state<ReturnType<typeof LibraryQueueHost>>();
	let overviewToggle = $state<HTMLButtonElement>();
	const showingTracks = $derived.by(() => collectionFilter === 'tracks' || (collectionFilter === 'saved-albums' && !memberAlbumView));
	let libraryTypeGroup: HTMLDivElement | undefined = $state();
	let collectionReceipt = $state<LibraryRefreshUpdate['runIfCurrent']>();
	let collectionAccount = $state.raw<LibraryRefreshUpdate['accountSession']>();
	type TrackLikesModule = typeof import('#lib/library/library-track-likes.svelte.js');
	let accountTrackLikes = $state.raw<ReturnType<TrackLikesModule['createLibraryTrackLikes']>>();
	let trackLikesModule: TrackLikesModule | undefined;
	let trackLikesLoading: Promise<void> | undefined;
	// Likes are fetched after the listing, so their code loads after first paint.
	const loadTrackLikes = () => (trackLikesLoading ??= import('#lib/library/library-track-likes.svelte.js')
		.then((module) => { trackLikesModule = module; }));
	const likeControls = (id: string) => accountTrackLikes?.controls(id);
	const showRecovery = $derived(showingTracks || !collectionReceipt);

	function readStoredDensity(): Density {
		try {
			return window.localStorage.getItem(DENSITY_KEY) === 'compact' ? 'compact' : 'comfortable';
		} catch {
			return 'comfortable';
		}
	}

	function onDensityChange(event: Event): void {
		const value = (event.currentTarget as HTMLSelectElement).value;
		if (value !== 'comfortable' && value !== 'compact') return;
		density = value;
		try {
			window.localStorage.setItem(DENSITY_KEY, value);
		} catch {
			// Storage refused: keep the choice in memory without a banner.
		}
	}

	function onRepeatChange(event: Event): void {
		media.setRepeat((event.currentTarget as HTMLSelectElement).value, browserStorage('local'));
	}

	let items: LibraryItem[] = $state([]);
	const albums = $derived(memberAlbums(items));
	let order: LibraryOrder = $state('original');
	const orderedItems = $derived(orderLibraryItems(items, order));
	/**
	 * Transient find-in-loaded-tracks query. Presentation-only: it filters
	 * the already-ordered rows below without fetching, queueing, starring
	 * or persisting anything. Cleared only at the account/auth boundary;
	 * same-account refreshes (including failed ones) preserve it.
	 */
	let findQuery = $state('');
	/**
	 * Which display fields the find searches. Visit-local like the query:
	 * never persisted, reset to `'both'` at the same account/auth
	 * boundaries that clear the query. Clearing the search text keeps it.
	 */
	let findScope: FindScope = $state('both');
	/**
	 * Recent applied find queries (device-local, bounded, per auth context).
	 * Recorded only when an applied query is left (blur, Clear search, a
	 * successful refresh, navigation away) and re-applied only by an explicit
	 * chip activation: loading, restoring or purging them never fills the
	 * field, filters rows or fetches. Purged at the same auth boundaries as
	 * favorites.
	 */
	let recentFinds: string[] = $state([]);
	let recentFindsInitialized = false;
	let recentFindsAnnouncement = $state('');
	let recentFindsEmpty: HTMLParagraphElement | null = $state(null);
	let staleAt: string | null = $state(null);
	let recoveredFromStale = $state(false);
	let loading = $state(true);
	let initialListingSettled = $state(false);
	let loadError: string | null = $state(null);
	let libraryUnavailable = $state(false);
	let retainedQueueWithoutListing = $state(false);
	let requiresSignIn = $state(false);
	const memberAlbumView = $derived(collectionFilter === 'saved-albums' && !!collectionReceipt && !requiresSignIn && !libraryUnavailable && albums.length > 0);
	const listingUnavailable = $derived(loading || libraryUnavailable || loadError !== null);
	const player = getAppPlayer();
	const commitQueue = player.commitQueue;
	const replaceQueue = player.replaceQueue;
	const queueController = player.queue;
	const media = player.media;
	const queue = $derived($queueController);
	// Retain implicit invalidation even when prune + inbound share batch into a nonempty queue.
	let queueConfirmGeneration = $state(0);
	let favorites: string[] = $state([]);
	let favoritesInitialized = $state(false);
	let favoritesAuthKey: string | null = null;
	let currentFavoriteEdit = $state(0);
	let favoriteEdit = 0;
	const pendingPlayerFavorites = new Map<string, { index: number }>();
	let favoriteBaseline: readonly string[] = [];
	let favoritesAnnouncement = $state('');
	// One shared polite outcome for order, view and clear actions: a new
	// outcome replaces the previous text (keyed re-announce), never queues.
	let browseAnnouncement = $state('');
	let browseAnnouncementVersion = $state(0);
	/**
	 * Explicit subset selection: page-local ordered stable IDs in checkbox
	 * activation order. Never persisted, never fetched, never shared across
	 * tabs; purged only at auth/account boundaries, pruned only against a
	 * successful snapshot. Declared here because the Selected-only
	 * projection below consumes it.
	 */
	let selectedIds: string[] = $state(createSelection());
	/**
	 * Transient view over the loaded list. Plain component state: never
	 * persisted, never fetched, reset on reload (fresh state) and at the
	 * auth boundary. Filters after ordering via the pure
	 * selectFavoriteItems/selectSelectedItems projections (loaded order as
	 * reshaped by ordering, never activation order); the queue never sees
	 * it, and switching views never mutates the selection.
	 */
	let view: 'all' | 'favorites' | 'selected' = $state('all');
	const displayedItems = $derived(
		view === 'all'
			? orderedItems
			: view === 'favorites'
				? selectFavoriteItems(orderedItems, favorites)
				: selectSelectedItems(orderedItems, selectedIds)
	);
	const visibleItems = $derived(filterLibraryItems(displayedItems, findQuery, findScope));
	let loadedTrackRows = $state.raw<typeof TrackRowsComponent>();
	let trackListFailed = $state(false);
	$effect(() => {
		if (!showingTracks || !visibleItems.length || loadedTrackRows) return;
		trackListFailed = false;
		let current = true;
		void import('./TrackRows.svelte').then(({ default: rows }) => {
			if (current) loadedTrackRows = rows;
		}, () => { if (current) trackListFailed = true; });
		return () => { current = false; };
	});
	// Visit-local presentation only; SSR and each account start with the flat list.
	let groupByArtist = $state(false);
	const artistGroups = $derived(groupByArtist ? groupLibraryItems(visibleItems) : []);
	// The final DOM row sequence in either presentation. Display-level
	// actions use this sequence so grouped rows and the queue agree.
	const renderedItems = $derived(
		groupByArtist ? artistGroups.flatMap((group) => group.items) : visibleItems
	);
	let groupingAnnouncement = $state('');

	function toggleArtistGrouping(): void {
		groupByArtist = !groupByArtist;
		groupingAnnouncement = groupByArtist ? 'Tracks grouped by artist.' : 'Flat track list restored.';
	}
	let viewSelect: HTMLSelectElement | null = $state(null);
	let scopeSelect: HTMLSelectElement | null = $state(null);
	let confirmClear = $state(false);
	let managementFeedback = $state('');
	let shelfSection: HTMLElement | null = $state(null);
	let shelfHeading: HTMLHeadingElement | null = $state(null);
	let clearButton: HTMLButtonElement | null = $state(null);
	const hiddenSelectionCount = $derived(
		hiddenSelectedCount(
			selectedIds,
			visibleItems.map((track) => track.id)
		)
	);
	// A retry notice belongs to the refused selection. Completed outcomes stay
	// visible until the next append or a boundary purge.
	let appendOutcome = $state.raw<{ text: string; forSelection?: readonly string[] } | null>(null);
	const appendFeedback = $derived(
		appendOutcome && (appendOutcome.forSelection === undefined || appendOutcome.forSelection === selectedIds)
			? appendOutcome.text : null
	);
	/**
	 * Range anchor: the most recently activated selection checkbox, or null
	 * after Clear selection, a boundary purge or a prune that dropped it.
	 * Plain component state, never persisted; an anchor hidden by find or
	 * view degrades Shift+click to a plain toggle inside `selectRange`.
	 */
	let rangeAnchorId: string | null = null;
	// Shift state of the checkbox click whose change event is in flight.
	let extendSelection = false;
	let queueExportAuthGeneration = $state(0);
	let refreshButton: HTMLButtonElement | null = $state(null);
	let libraryList: HTMLDivElement | null = $state(null);
	const showRefresh = $derived(showingTracks || (!loading && (showRecovery || !!accountTrackLikes?.feedback)));
	$effect.pre(() => {
		// Likes can finish after listing Refresh has already restored focus.
		if (!loading && !showRefresh && refreshButton && document.activeElement === refreshButton) {
			libraryTypeGroup?.querySelector<HTMLButtonElement>('button[aria-pressed="true"]')?.focus({ preventScroll: true });
		}
	});
	/**
	 * Transient queue-only filter text, owned here (not in the panel) so
	 * it survives the panel unmounting/remounting across library refresh
	 * branch swaps. Cleared only at the account/auth boundary below;
	 * same-account refreshes preserve it. Never persisted or fetched.
	 */
	let queueFilterQuery = $state('');
	let playerQueue = $state<ReturnType<typeof PlayerQueue>>();
	let QueueView = $state.raw<typeof PlayerQueue>();
	let queueLoadFailed = $state(false);
	$effect(() => {
		// Once mounted, the panel owns focus recovery when the last row is cleared.
		if (!queue.tracks.length || QueueView) return;
		let current = true;
		queueLoadFailed = false;
		void import('#lib/player/PlayerQueue.svelte').then(async ({ default: view }) => {
			if (!current) return;
			const active = document.activeElement;
			const target = ['#queue-filter-input', '#queue-filter-input + button', '[data-queue-heading]']
				.find((selector) => active?.matches(selector));
			QueueView = view;
			await tick();
			if (target && shareAlive && !active?.isConnected && document.activeElement === document.body) {
				document.querySelector<HTMLElement>(target)?.focus({ preventScroll: true });
			}
		}, () => { if (current) queueLoadFailed = true; });
		return () => { current = false; };
	});
	const queuePending = $derived(queue.tracks.length > 0 && !QueueView);
	function dragOverEmptyQueue(event: DragEvent): void {
		const drag = activeTrackDrag(event);
		if (listingUnavailable || drag?.queue !== null) return;
		event.preventDefault();
		if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy';
	}

	function dropOnEmptyQueue(event: DragEvent): void {
		const drag = droppedTrackDrag(event);
		if (listingUnavailable || drag?.queue !== null) return;
		event.preventDefault();
		insertQueuedIds(drag.ids, null);
		endTrackDrag();
	}
	const showQueue = $derived(queue.tracks.length > 0 || retainedQueueWithoutListing || (!libraryUnavailable && items.length > 0));
	/**
	 * True only when a refresh starts while the filter input holds focus.
	 * A branch swap (error/empty) unmounts the panel, so completion restores
	 * focus to the remounted input in that case — and never otherwise.
	 * Background refreshes keep the panel mounted, making this a no-op there.
	 */
	let restoreFilterFocus = false;
	const repeat = media.repeat;

	let shareInvalid = $state(false);
	let shareAlive = true;
	let draggedLibraryItem: LibraryItem | null = null;
	// Queue-row share outcomes live apart from the browse share feedback so a
	// queue action never touches browse-row announcements (and vice versa).
	// An outcome belongs to the queue it was produced for: any queue or
	// selection change swaps the queue object and hides it (no effect needed).
	let queueShareOutcome: { status: string; fallbackUrl: string | null; forQueue: QueueState | null } =
		$state.raw({ status: '', fallbackUrl: null, forQueue: null });
	const queueShare = createQueueShare({
		getQueue: () => queueController.snapshot,
		getPosition: media.sharePosition,
		getOrigin: () => window.location.origin,
		getClipboard: clipboardWriter,
		shortTitle,
		onOutcome: (status, fallbackUrl, forQueue) => {
			queueShareOutcome = { status, fallbackUrl, forQueue };
		}
	});
	const queueShareStatus = $derived(
		queueShareOutcome.forQueue === queue ? queueShareOutcome.status : ''
	);
	const queueShareFallbackUrl = $derived(
		queueShareOutcome.forQueue === queue ? queueShareOutcome.fallbackUrl : null
	);
	// A link is consumed once per navigation, never replayed by Refresh or
	// across an account boundary. Deferred seeks belong to one loaded source.
	let handledShareSearch: string | null = null;
	let shareEntryUrl: URL | undefined;
	/**
	 * Favorites export feedback. Exporting is read-only: the handlers only
	 * snapshot `favoriteTracks` and write feedback here. The feedback is
	 * fenced to the arranged favorites it was produced from (see
	 * `favoritesExportCurrentKey` below): arranging, unstarring or an auth
	 * boundary retires it instead of leaving a stale success claim or a
	 * previous account's fallback text on screen.
	 */
	let favoritesExportStatus = $state('');
	let favoritesExportFallback: string | null = $state(null);
	let favoritesExportFeedbackKey: string | null = $state(null);
	const favoritesExport = createFavoritesExport({
		isEmpty: () => favoriteTracks.length === 0,
		snapshot: favoritesExportSnapshot,
		currentKey: currentFavoritesExportKey,
		clearFeedback: () => {
			favoritesExportStatus = '';
			favoritesExportFallback = null;
			favoritesExportFeedbackKey = null;
		},
		setFeedback: (key, status, fallback) => {
			favoritesExportFeedbackKey = key;
			favoritesExportStatus = status;
			if (fallback !== undefined) favoritesExportFallback = fallback;
		}
	});
	const clearFavoritesExportFeedback = favoritesExport.clear;
	const releaseFavoritesDownload = favoritesExport.release;
	const copyFavoritesText = favoritesExport.copy;
	const downloadFavoritesM3U = favoritesExport.downloadM3U;

	let trackMenu = $state.raw<MenuRequest | null>(null);
	let TrackMenu = $state.raw<typeof ContextMenu>();
	$effect(() => {
		const request = trackMenu;
		if (!request || TrackMenu) return;
		const pending = new AbortController();
		const cancel = () => { if (trackMenu === request) trackMenu = null; };
		const options = { capture: true, signal: pending.signal };
		document.addEventListener('focusin', cancel, options);
		document.addEventListener('pointerdown', cancel, options);
		document.addEventListener('keydown', (event) => { if (event.key === 'Escape') cancel(); }, options);
		void import('#lib/interactions/ContextMenu.svelte').then(({ default: menu }) => {
			if (pending.signal.aborted || trackMenu !== request) return;
			if (request.invoker.getClientRects().length) TrackMenu = menu;
			else cancel();
		}, () => {
			if (pending.signal.aborted || trackMenu !== request) return;
			cancel();
			announceBrowse('Could not open track actions. Reload to try again.');
		});
		return () => pending.abort();
	});
	// Warm the menu after hydration: the lazy queue view shares this module,
	// so a cold queue never waits on it and a first menu usually opens at once.
	$effect(() => {
		void import('#lib/interactions/ContextMenu.svelte').then(({ default: menu }) => { TrackMenu ??= menu; }, () => {});
	});
	let libraryStorage: ReturnType<typeof browserStorage> = null;
	let librarySession: LibraryRefreshUpdate['accountSession'];

	const refresher = createLibraryRefresher({
		sessionStorage: () => browserStorage('session'),
		onAccessRefused: () => { resetShareAtAuthBoundary(); player.purgeAtAuthBoundary(); },
		invalidateLibraryCache: () => {
			clearFavoritesExportFeedback();
			releaseFavoritesDownload();
			favorites = [];
			favoritesInitialized = false;
			favoritesAnnouncement = '';
			resetRecentFinds();
			invalidateLibraryCache();
		},
		onStateChange: (state, receipt) => {
			const { isCurrent, authoritative, authBoundary, runIfCurrent, sessionBinding } = receipt;
			if (!isCurrent()) return;
			if (receipt.accountSession && sessionBinding) player.bindBrowserPlayback(receipt.accountSession, sessionBinding);
			if (receipt.storageScope !== undefined) {
				libraryStorage = receipt.storageScope;
				librarySession = receipt.accountSession;
			}
			if (authBoundary && !state.verificationSuspended) {
				libraryStorage = null;
				librarySession = undefined;
			}
			collectionReceipt = runIfCurrent;
			collectionAccount = receipt.accountSession;
			const revoked = authBoundary && !state.verificationSuspended;
			if (sessionBinding && runIfCurrent) {
				// The menu snapshots checked preferences; retire it with the verified controls.
				const publish = () => {
					accountTrackLikes ??= trackLikesModule?.createLibraryTrackLikes(() => { trackMenu = null; });
					void accountTrackLikes?.publish(receipt, state.items);
				};
				if (trackLikesModule) publish();
				else void loadTrackLikes().then(publish, () => {});
			} else if (revoked) accountTrackLikes?.clear();
			else if (state.loading) {
				accountTrackLikes?.beginRefresh();
				void loadTrackLikes().catch(() => {});
			} else accountTrackLikes?.retire();
			// Refreshed/auth-boundary snapshots invalidate captured intents.
			trackMenu = null;
			endTrackDrag();
			if (!isCurrent()) return;
			// A listener can tab into the old listing while Refresh is pending.
			const active = authoritative && !authBoundary && !state.loadError && !state.libraryUnavailable &&
				libraryList ? document.activeElement : null;
			const focusedTrackControl = active && libraryList?.contains(active) && active instanceof HTMLElement
				? active : null;
			// The old listing stays interactive while Refresh is pending. Read focus
			// at publication, since the listener can tab into a group in the meantime.
			const focusedRow = authoritative && !authBoundary && !state.loadError && !state.libraryUnavailable &&
				groupByArtist ? focusedLibraryRow() : null;
			const focusedGroup = focusedRow?.closest('.nt-artist-group');
			const focusedKey = focusedGroup ? focusedRow?.getAttribute('data-library-key') ?? null : null;
			const priorRows = focusedKey === null ? [] : renderedItems.map(libraryItemKey);
			draggedLibraryItem = null;
			if (authoritative && !authBoundary && !state.loadError && !state.libraryUnavailable) {
				preserveTrackFocus(isCurrent);
			}
			items = state.items;
			recoveredFromStale = staleAt !== null && authoritative && !authBoundary &&
				!state.libraryUnavailable && !state.loadError;
			staleAt = state.staleAt;
			loading = state.loading;
			if (!loading) initialListingSettled = true;
			loadError = state.loadError;
			libraryUnavailable = state.libraryUnavailable;
			// Keep the empty focus target even if the last queued row is removed during a retry.
			retainedQueueWithoutListing = !revoked && (state.loading || state.libraryUnavailable || !!state.loadError) &&
				(retainedQueueWithoutListing || queueController.snapshot.tracks.length > 0);
			requiresSignIn = state.requiresSignIn;
			if (revoked) {
				albumQuery = '';
				queueFilterQuery = '';
				clearFavoritesExportFeedback();
				releaseFavoritesDownload();
				favoriteBaseline = favorites = [];
				favoritesInitialized = false;
				favoritesAnnouncement = '';
			}
			if (state.loadError && state.items.length === 0) {
				findQuery = '';
				findScope = 'both';
				view = 'all';
				groupByArtist = false;
				groupingAnnouncement = '';
				confirmClear = false;
				managementFeedback = '';
				recentFinds = [];
				recentFindsInitialized = false;
				recentFindsAnnouncement = '';
			}
			if (!revoked && (state.loading || state.items.length === 0)) {
				player.browseCopy.invalidate();
				clearFavoritesExportFeedback();
				media.clearShareSeek();
			}
			if (!isCurrent()) return;
			let restoredQueue = false;
			if (authoritative && !authBoundary && !state.libraryUnavailable) {
				if (sessionBinding && queueController.setLibraryBinding(sessionBinding)) {
					player.purgeAtAuthBoundary();
					queueController.setLibraryBinding(sessionBinding);
				}
				const reconciled = player.reconcileLibrary(state.items, isCurrent, (queueChanged) => {
					if (queueChanged) queueConfirmGeneration += 1;
				});
				if (reconciled && isCurrent() && receipt.deviceScope && receipt.storageScope) {
					const restored = queueController.restoreLibraryQueue(receipt.storageScope, () => state.items.map(queuedTrackFor));
					if (restored && isCurrent()) restoredQueue = replaceQueue(restored);
				}
			}
			// Queue publication can reenter the route and revoke this receipt.
			if (!isCurrent()) return;
			// Purge on an auth boundary; reconcile against fresh membership only.
			if (authoritative) {
				if ((state.loadError && state.items.length === 0) || state.libraryUnavailable) {
					if (selectedIds.length > 0 || appendOutcome !== null || rangeAnchorId !== null) {
						purgeSelection();
					}
				} else if (!state.loadError) {
					const snapshotIds = state.items.map((track) => track.id);
					selectedIds = pruneSelection(selectedIds, snapshotIds);
					if (rangeAnchorId !== null && !snapshotIds.includes(rangeAnchorId)) {
						rangeAnchorId = null;
					}
				}
			}
			// Bootstrap once after an authenticated load has minted the context.
			// Memory stays authoritative for this visit, even if persistence
			// fails; Refresh must not overwrite pending edits with stale storage.
			// Auth transitions and access refusals reset both memory and bootstrap.
			if (authoritative && !state.loadError && !state.libraryUnavailable) {
				const session = libraryStorage, key = favoritesKey(session);
				if (!favoritesInitialized || (sessionBinding ? key !== favoritesAuthKey : !favoritesAuthKey && key)) {
					favoritesAuthKey = key;
					currentFavoriteEdit++;
					pendingPlayerFavorites.clear();
					favoriteBaseline = loadFavorites(session, browserStorage('local'));
					favorites = !sessionBinding && favoritesInitialized ? [...new Set([...favoriteBaseline, ...favorites])] : [...favoriteBaseline];
					favoritesInitialized = true;
				}
				if (!recentFindsInitialized) {
					recentFinds = loadRecentFinds(libraryStorage, browserStorage('local'));
					recentFindsInitialized = true;
				}
				applyShareLink(restoredQueue);
			} else if (!state.loading) currentFavoriteEdit++; // Retire feedback without invalidating pending writes.
			if (!isCurrent()) return;
			if (focusedTrackControl) {
				// Moving a keyed row can blur its existing control. Restore that same
				// node after rendering if it survived and focus fell back to the page.
				void tick().then(() => {
					if (isCurrent() && showingTracks && libraryList?.contains(focusedTrackControl) &&
						(document.activeElement === null || document.activeElement === document.body)) {
						focusedTrackControl.focus();
					}
				});
			}
			if (focusedGroup && focusedKey !== null) {
				const { nextId, previousId } = selectedRowRecoveryIds(
					priorRows, focusedKey, renderedItems.map(libraryItemKey)
				);
				focusAfterLibraryRowRemoval(nextId, previousId, {
					rowAttribute: 'data-library-key',
					canRecover: () => isCurrent() && showingTracks && groupByArtist && !focusedGroup.isConnected
				});
			}
			// Same-account refresh completion: the panel may have remounted
			// (branch swap), so hand focus back to the filter input the user
			// was typing in. Background refreshes keep the panel mounted, so
			// the restore is a no-op there. Any other focus placement (or an
			// empty query) is left alone. The page-script unit harness runs
			// this handler with neither DOM nor svelte bindings, so the
			// restore is skipped there.
			if (!state.loading && restoreFilterFocus) {
				restoreFilterFocus = false;
				if (
					queueFilterQuery !== '' &&
					typeof document !== 'undefined' &&
					typeof tick === 'function'
				) {
					void tick().then(() => {
						if (isCurrent()) {
							document.getElementById('queue-filter-input')?.focus({ preventScroll: true });
						}
					});
				}
			}
		}
	});

	// e2e contract hooks (e2e/helpers/contract.ts TESTIDS) owned by sibling
	// slices: usage metering and plan-limit enforcement land with the
	// venture slices that own them. The placeholder below keeps its hook
	// rendered until then.
	const overLimit = false;
	// Queue metadata alone is not playable media: the player renders only
	// when resolveStreamUrl finds a real (non-blank) stream URL.
	const currentTrack = $derived(queueCurrentTrack(queue));
	const queuedIds = $derived(new Set(queue.tracks.map((track) => track.id)));
	// One-action bulk queue: the same final rendered ordered collection the
	// rows render, so sorting, filtering or grouping changes what an
	// activation appends. The count names only missing IDs, never the total.
	const bulkMissing = $derived(missingDisplayedTracks(renderedItems, queuedIds));
	const bulkDisabled = $derived(
		libraryUnavailable || renderedItems.length === 0 || bulkMissing.length === 0
	);
	const bulkAllQueued = $derived(
		!libraryUnavailable && renderedItems.length > 0 && bulkMissing.length === 0
	);
	// Play-from-top stays enabled while everything is queued: selecting the
	// first displayed track's slot is still useful.
	const playDisplayedDisabled = $derived(libraryUnavailable || renderedItems.length === 0);
	const tabTitle = $derived(libraryTabTitle(currentTrack));
	// Captured before any title effect runs; the browser-only guard keeps SSR free of document access.
	const priorDocumentTitle = typeof document === 'undefined' ? null : document.title;
	const favoriteIds = $derived(new Set(favorites));
	// Favorites render in star order; ids absent from the current library
	// stay stored but unlisted (there is no title to show for them).
	const favoriteTracks = $derived(
		favorites
			.map((id) => items.find((track) => track.id === id) ?? null)
			.filter((track): track is LibraryItem => track !== null)
	);
	// Feedback stays visible only while the arranged favorites (ids and
	// display labels, in order) are exactly the ones it was exported from.
	const favoritesExportCurrentKey = $derived(currentFavoritesExportKey());
	const favoritesExportStatusShown = $derived(
		favoritesExportFeedbackKey !== null && favoritesExportFeedbackKey === favoritesExportCurrentKey
			? favoritesExportStatus
			: ''
	);
	const favoritesExportFallbackShown = $derived(
		favoritesExportFeedbackKey !== null && favoritesExportFeedbackKey === favoritesExportCurrentKey
			? favoritesExportFallback
			: null
	);

	function trackCountLabel(count: number): string {
		return `${count} ${count === 1 ? 'track' : 'tracks'}`;
	}

	function missingDisplayedTracks(
		displayed: readonly LibraryItem[],
		existingIds: ReadonlySet<string>
	): LibraryItem[] {
		const knownIds = new Set(existingIds);
		return displayed.filter((track) => {
			if (knownIds.has(track.id)) return false;
			knownIds.add(track.id);
			return true;
		});
	}

	function queuedTrackFor(item: LibraryItem): Track {
		// Library display fields only: the bulk append and the favorites
		// export snapshot never carry a stream URL.
		const album = typeof item.release === 'string' ? item.release.trim() : '';
		const artworkUrl = libraryArt(item, 500);
		return {
			id: item.id,
			title: displayTitle(item),
			...(typeof item.title !== 'string' || !item.title.trim() ? { titleIsFallback: true } : {}),
			artist: displayArtist(item) ?? '',
			...(album ? { album } : {}),
			...(artworkUrl ? { artworkUrl } : {}),
			...(typeof item.duration_ms === 'number' && item.duration_ms > 0 ? { durationMs: item.duration_ms } : {}),
			streamUrl: ''
		};
	}

	// The play path carries the item's stream URL like row selection does.
	// A separate one-parameter mapper (no positional flag), so a bare
	// `.map(...)` reference can never bind the array index to it.
	function playableTrackFor(item: LibraryItem): Track {
		const streamUrl = resolveStreamUrl({ streamUrl: item.streamUrl });
		return { ...queuedTrackFor(item), streamUrl: queueController.hasLibrarySource(item.id, streamUrl) ? streamUrl : '' };
	}

	/**
	 * The append core shared by the bulk action and play-from-top: missing
	 * tracks join the end in displayed order, the existing arrangement and
	 * current selection survive, and an empty queue starts at its first row.
	 */
	function appendMissingTracks(missing: readonly Track[]): QueueState {
		const queue = queueController.snapshot;
		return {
			tracks: [...queue.tracks, ...missing],
			currentIndex: queue.currentIndex < 0 ? 0 : queue.currentIndex
		};
	}

	function selectTrack(id: string, item = items.find((track) => track.id === id)): boolean {
		if (!item || !queueController.hasLibraryTrack(id)) return false;
		player.browseCopy.invalidate();
		media.clearShareSeek();
		// Preserve append-only row selection; only an inbound link explicitly
		// selects its target. Stream-less items still carry display fields only.
		return replaceQueue(addTrack(queueController.snapshot, playableTrackFor(item)));
	}

	/**
	 * Append every displayed-but-missing track in displayed order. The
	 * deduplicated snapshot preserves addTrack's append/current-index semantics
	 * in one immutable queue update, so the existing arrangement, current
	 * selection and stored metadata survive; repeating the activation adds
	 * nothing. The count names only the missing IDs this activation appended —
	 * metadata-only, never audible playback.
	 */
	function addDisplayedTracksToQueue(): void {
		const missing = missingDisplayedTracks(renderedItems, new Set(queueController.snapshot.tracks.map((track) => track.id)))
			.filter((item) => queueController.hasLibraryTrack(item.id));
		if (missing.length === 0) return;
		if (!replaceQueue(appendMissingTracks(missing.map(queuedTrackFor)))) return;
		player.announceQueue(`Added ${missing.length} ${missing.length === 1 ? 'track' : 'tracks'} to the queue.`);
	}

	/**
	 * Non-destructive play-from-top: append the missing displayed tracks
	 * through the shared core, then select the first appended one (or the
	 * first displayed track's existing slot when everything is queued).
	 * Playback is attempted once, inside the gesture's activation window; a
	 * rejected play() leaves the track selected but paused and is reported
	 * as such — never retried. Any queue replacement after this activation
	 * (another action, an auth teardown) fences the late outcome.
	 */
	async function playLibraryItems(candidates: readonly LibraryItem[]): Promise<void> {
		if (libraryUnavailable) return;
		const displayed = candidates.filter((item) => queueController.hasLibraryTrack(item.id));
		const missing = missingDisplayedTracks(displayed, new Set(queueController.snapshot.tracks.map((track) => track.id)));
		const skipped = missingDisplayedTracks(displayed, new Set()).length - missing.length;
		// Appended IDs are new and unique, so one lookup finds the first
		// appended track, or the first displayed track's existing slot.
		const first = missing[0] ?? displayed[0];
		const base = appendMissingTracks(missing.map(playableTrackFor));
		const index = base.tracks.findIndex((track) => track.id === first?.id);
		const target = base.tracks[index];
		if (!target) return;
		// Bulk-added slots are metadata-only. This explicit play gesture
		// hydrates only its selected slot, preserving every other queued row.
		const evidence = queueController.sourceForQueuedPlay(target.id, resolveStreamUrl(target) || resolveStreamUrl({ streamUrl: first?.streamUrl }));
		if (!evidence) return;
		const counts = `Added ${missing.length}${skipped > 0 ? `, ${skipped} already queued` : ''}.`;
		await media.playSelected(base, index, { ...evidence, isCurrent: () => shareAlive && evidence.isCurrent() }, counts);
	}

	let favoritesAction = 0;
	function queueFavorites(): void {
		if (favoriteTracks.length === 0) return;
		const action = ++favoritesAction;
		const before = queueController.snapshot.tracks.length;
		// Use the shelf's resolved star order and the same deduping path as
		// individual taps. No persistence, playback, or account lookup here.
		for (const track of favoriteTracks) {
			if (!selectTrack(track.id, track)) return;
		}
		if (action !== favoritesAction) return;
		const added = queueController.snapshot.tracks.length - before;
		player.announceQueue(`Queued ${added} ${added === 1 ? 'favorite' : 'favorites'}, ${favoriteTracks.length - added} already queued.`);
	}

	/** Snapshot the listed favorites, in arranged order, as queue display tracks. */
	function favoritesExportSnapshot(): QueueState {
		return createQueue(favoriteTracks.map(queuedTrackFor));
	}

	function currentFavoritesExportKey(): string {
		return favoritesExportSnapshot()
			.tracks.map((track) => `${track.id}\u0000${track.title}\u0000${track.artist}`)
			.join('\u0001');
	}

	function resetShareAtAuthBoundary(): void {
		if (typeof document !== 'undefined' && document.activeElement?.closest('#library-queue-panel')) {
			void tick().then(() => {
				if (!shareAlive || document.activeElement !== document.body) return;
				const signIn = showingTracks ? null
					: document.querySelector<HTMLAnchorElement>('section[aria-label="Library collections"] a[href="/login"]');
				const recovery = signIn ?? refreshButton;
				recovery?.focus();
			});
		}
		queueExportAuthGeneration += 1;
		if (typeof window !== 'undefined') handledShareSearch = window.location.search;
		if (queueController.snapshot.tracks.length) queueConfirmGeneration += 1;
		queueShare.reset();
		shareInvalid = false;
	}

	type ClipboardWriter = { writeText: (text: string) => Promise<void> };

	/** Match demo copy: feature-detect inside a try (even the getter may throw). */
	function clipboardWriter(): ClipboardWriter | undefined {
		try {
			const candidate = navigator.clipboard;
			return typeof candidate?.writeText === 'function' ? candidate : undefined;
		} catch {
			return undefined;
		}
	}

	async function copyTrackLink(id: string, item = items.find((track) => track.id === id)): Promise<void> {
		const generation = player.browseCopy.invalidate();
		if (!item || loading) return;
		const current = queueCurrentTrack(queueController.snapshot);
		const seconds =
			current?.id === id ? media.sharePosition() : 0;
		if (typeof seconds !== 'number' || !Number.isFinite(seconds) || seconds < 0) return;
		let url: string;
		try {
			url = `${window.location.origin}/library?${buildShareQuery(id, seconds)}`;
		} catch {
			return;
		}
		let copied = false;
		try {
			const clipboard = clipboardWriter();
			if (clipboard) {
				await clipboard.writeText(url);
				copied = true;
			}
		} catch {
			// Clipboard refusal falls back to a manual copy if this attempt still owns feedback.
		}
		if (!shareAlive || generation !== player.browseCopy.generation) return;
		const status = copied ? `Copied link for ${shortTitle(displayTitle(item))}.` : '';
		player.browseCopy.settle(generation, status, copied ? null : url);
	}

	function applyShareLink(restoredQueue = false): void {
		// A failed/unavailable load cannot resolve a link against the library.
		// Leave it unconsumed for Retry; auth resets still fence account changes.
		if (typeof window === 'undefined' || !shareAlive || loading || loadError || libraryUnavailable) return;
		const { pathname, search } = window.location;
		// Back/Forward may have moved the browser to a different entry while the
		// previous Library view is still mounted and finishing verification.
		if (shareEntryUrl && (shareEntryUrl.pathname !== pathname || shareEntryUrl.search !== search)) return;
		if (search === handledShareSearch) return;
		handledShareSearch = search;
		const account = queueExportAuthGeneration;
		// A native retry can run after the URL changes but before afterNavigate.
		const inputIsCurrent = () => shareAlive && account === queueExportAuthGeneration &&
			handledShareSearch === search && window.location.search === search;
		shareInvalid = false;
		const params = new URLSearchParams(search);
		if (!params.has('track') && !params.has('t')) return media.clearShareSeek();
		const intent = media.beginShareInput();
		const target = resolveShareTarget(
			{ track: params.get('track'), t: params.get('t') },
			items.map((track) => track.id)
		);
		if (
			!target ||
			!Number.isFinite(target.seconds) ||
			params.getAll('track').length !== 1 ||
			params.getAll('t').length !== 1
		) {
			shareInvalid = true;
			return;
		}
		if (player.claimShareEntry?.(restoredQueue) === false) return;
		// A newly consumed navigation must not inherit consent for the old arrangement.
		queueConfirmGeneration += 1;
		if (!selectTrack(target.trackId) || !inputIsCurrent()) return;
		const appended = queueController.snapshot;
		if (!replaceQueue(
			selectQueueIndex(appended, appended.tracks.findIndex((track) => track.id === target.trackId))
		)) return;
		const trySeek = media.captureShareSeek(intent, target, inputIsCurrent);
		if (!trySeek) return;
		// Try after the keyed audio mounts; the controller handles native retries.
		void tick().then(trySeek);
	}

	if (typeof window !== 'undefined') {
		afterNavigate(() => {
			shareEntryUrl = new URL(window.location.href);
			const params = page.url.searchParams;
			albumQuery = params.get('album') ?? '';
			collectionFilter = (params.has('album') || params.get('view') === 'albums' || (page.state.libraryAlbums && !params.has('track')))
				? 'saved-albums' : 'tracks';
			// The router restores the entry's snapshot after this callback.
			void tick().then(() => applyShareLink());
		});
	}

	/**
	 * Metadata-only direct selection: apply the validated selectTrack
	 * transition on the ORIGINAL queue coordinate, preserving every track id
	 * and arrangement. Never transport, audio, provider or stream
	 * language. Reselecting the current row is an observable no-op that keeps
	 * the existing feedback; stale or invalid coordinates select nothing.
	 */
	function selectQueuedTrack(index: number): void {
		const queue = queueController.snapshot;
		if (!Number.isInteger(index) || index < 0 || index >= queue.tracks.length) return;
		if (index === queue.currentIndex) return;
		const target = queue.tracks[index];
		if (target === undefined) return;
		const selected = selectQueueIndex(queue, index);
		if (selected === queue) return;
		if (!commitQueue(selected, 'select')) return;
		const title = target.title?.trim() ? target.title : target.id;
		player.announceQueue(`Selected ${title}`);
	}

	async function playQueuedTrack(id: string): Promise<void> {
		const queue = queueController.snapshot;
		if (loading || libraryUnavailable) return;
		const index = queue.tracks.findIndex((track) => track.id === id);
		const target = queue.tracks[index];
		if (!target) return;
		const evidence = queueController.sourceForQueuedPlay(id, resolveStreamUrl(target) || undefined);
		if (!evidence) return;
		await media.playSelected(queue, index, { ...evidence, isCurrent: () => shareAlive && evidence.isCurrent() });
	}

	function trimPreviousTracks(): void {
		const queue = queueController.snapshot;
		const trimmed = keepCurrentAndUpcoming(queue);
		// Announce real trims only: a no-op trim must not chatter the live
		// region. Rows before the selection are only unselected, never proof
		// of listening, so the copy never calls them played.
		if (trimmed === queue) return;
		const removed = queue.tracks.length - trimmed.tracks.length;
		if (!commitQueue(trimmed, 'trim')) return;
		player.announceQueue(`Removed ${removed} ${removed === 1 ? 'track' : 'tracks'} before the current track.`);
	}

	function trimUpcomingTracks(): void {
		const queue = queueController.snapshot;
		const trimmed = clearUpcoming(queue);
		// Announce real trims only: a no-op trim must not chatter the live
		// region.
		if (trimmed === queue) return;
		const removed = queue.tracks.length - trimmed.tracks.length;
		if (!commitQueue(trimmed, 'trim')) return;
		player.announceQueue(`Removed ${removed} upcoming ${removed === 1 ? 'track' : 'tracks'}.`);
	}

	function editFavorites(
		update: (latest: readonly string[]) => readonly string[],
		applied?: (before: readonly string[], after: readonly string[]) => void,
		placement?: { id: string; crossed: string; direction: FavoriteMoveDirection; loaded: ReadonlySet<string> },
		playerId?: string
	): Promise<FavoriteWrite> {
		const session = libraryStorage, owner = librarySession;
		const retired = () => owner && !owner.isCurrent();
		const key = playerId || retired() ? favoritesAuthKey : favoritesKey(session);
		const sameVisit = () => shareAlive && favoritesInitialized && favoritesAuthKey === key &&
			favoritesKey(browserStorage('session')) === key;
		if (retired() && (playerId || !sameVisit())) return Promise.resolve(null);
		const edit = ++favoriteEdit;
		const before = favorites;
		const optimistic = update(before);
		const notePublication = (previous: readonly string[]) => {
			const selected = queueCurrentTrack(queueController.snapshot)?.id;
			if (selected && previous.includes(selected) !== favorites.includes(selected)) currentFavoriteEdit++;
		};
		// An explicit same-track edit supersedes the rollback, including an already-satisfied clear.
		if (!playerId) for (const id of pendingPlayerFavorites.keys()) {
			const pressed = optimistic.includes(id), alternate = pressed ? before.filter((value) => value !== id) : [...new Set([...before, id])];
			if (update(alternate).includes(id) === pressed) pendingPlayerFavorites.delete(id);
		}
		const rollback = playerId ? { index: pendingPlayerFavorites.get(playerId)?.index ?? before.indexOf(playerId) } : null;
		if (playerId && rollback) pendingPlayerFavorites.set(playerId, rollback);
		favorites = [...optimistic];
		notePublication(before);
		const selection = queueController.selectionGeneration, ownsWrite = () => shareAlive && favoritesInitialized && favoritesAuthKey === key;
		const stale = () => !!playerId && (!ownsWrite() || selection !== queueController.selectionGeneration || pendingPlayerFavorites.get(playerId) !== rollback);
		let base = before, superseded = false;
		return updateStoredFavorites(session, browserStorage('local'), key, (latest) => {
			base = latest;
			return (superseded = stale()) ? latest : update(latest);
		}, undefined, owner?.run).then((committed) => {
			if (retired()) {
				if (playerId || !sameVisit()) return null;
				committed = null;
			} else if ((playerId && !ownsWrite()) || favoritesKey(session) !== key) return null;
			superseded ||= !committed && stale();
			if (playerId && rollback && pendingPlayerFavorites.get(playerId) === rollback) {
				pendingPlayerFavorites.delete(playerId);
				if (superseded && favorites.includes(playerId) !== (rollback.index >= 0)) {
					const previous = favorites;
					favorites = favorites.filter((id) => id !== playerId);
					if (rollback.index >= 0) favorites.splice(rollback.index, 0, playerId);
					notePublication(previous);
				}
			}
			if (superseded) return null;
			const wrote = committed !== null && JSON.stringify(base) !== JSON.stringify(committed);
			if (edit !== favoriteEdit) {
				if (wrote) favoriteBaseline = update(favoriteBaseline);
				return committed ? 'saved' : 'visit';
			}
			const optimistic = favorites; // Includes per-track rollbacks that settled ahead of this write.
			if (!committed) { applied?.(before, optimistic); return 'visit'; }
			const visitOnly = placement && !favoriteBaseline.includes(placement.id) && !committed.includes(placement.id)
				? placement : undefined;
			if (wrote || JSON.stringify(favoriteBaseline) !== JSON.stringify(committed)) {
				const baseline = new Set(favoriteBaseline);
				const visit = new Set(optimistic);
				const durable = committed.filter((id) => !baseline.has(id) || visit.has(id));
				const visible = new Set(durable);
				const survives = (id: string) => visible.has(id) || (!baseline.has(id) && visit.has(id));
				const moved = visitOnly && survives(visitOnly.crossed) ? visitOnly : undefined;
				const beforeNeighbor = new Map<string, string[]>();
				let pending: string[] = [];
				for (const id of moved ? before : optimistic) {
					if (visible.has(id)) {
						if (pending.length) beforeNeighbor.set(id, pending);
						pending = [];
					} else if (!baseline.has(id) && id !== moved?.id) pending.push(id);
				}
				const reconciled = [...durable.flatMap((id) => [...(beforeNeighbor.get(id) ?? []), id]), ...pending];
				if (moved) {
					const order = reconciled.filter((id) => moved.loaded.has(id));
					order.splice(order.indexOf(moved.crossed) + Number(moved.direction === 'down'), 0, moved.id);
					// Add a loaded slot without shifting the reconciled hidden slots.
					reconciled.push(moved.id);
					let slot = 0;
					favorites = reconciled.map((id) => moved.loaded.has(id) ? order[slot++] : id);
				} else favorites = reconciled;
			}
			notePublication(optimistic);
			favoriteBaseline = committed;
			const displayMove = visitOnly && favorites.includes(visitOnly.crossed);
			applied?.(displayMove ? before : base, displayMove ? favorites : committed);
			return 'saved';
		});
	}

	function toggleFavorite(id: string, playerWrite = false): Promise<FavoriteWrite> {
		const remove = favorites.includes(id);
		favoritesAnnouncement = '';
		// Favorites-only unmounts an unstarred row, including its focused button.
		// All-tracks keeps that button mounted and must leave focus alone.
		if (!playerWrite && view === 'favorites' && remove) focusLibraryView();
		return editFavorites((latest) => remove ? latest.filter((favorite) => favorite !== id) : [...new Set([...latest, id])], undefined, undefined, playerWrite ? id : undefined);
	}

	function focusLibraryView(): void {
		void tick().then(() => viewSelect?.focus({ preventScroll: true }));
	}

	function announceBrowse(text: string): void {
		browseAnnouncement = text;
		browseAnnouncementVersion += 1;
	}

	const VIEW_LABELS = {
		all: 'All tracks',
		favorites: 'Favorites only',
		selected: 'Selected only'
	} as const;

	function setView(next: typeof view): void {
		// Announce real scope changes only: reselecting the current view
		// changes nothing and stays silent.
		if (next === view) return;
		view = next;
		announceBrowse(`Showing ${VIEW_LABELS[next]}`);
	}

	function onOrderChange(event: Event): void {
		const select = event.currentTarget as HTMLSelectElement;
		const next = select.value as LibraryOrder;
		if (next === order) return;
		order = next;
		announceBrowse(`List ordered: ${select.selectedOptions[0]?.textContent?.trim() ?? next}`);
	}

	function onViewChange(event: Event): void {
		const next = (event.currentTarget as HTMLSelectElement).value;
		if (next === 'all' || next === 'favorites' || next === 'selected') setView(next);
	}

	function showAllTracks(): void {
		setView('all');
		focusLibraryView();
	}

	function toggleQueuedFavorite(id: string): void {
		const track = queueController.snapshot.tracks.find((track) => track.id === id);
		if (!track || !favoritesInitialized || loading || loadError || libraryUnavailable) return;
		const wasFavorite = favorites.includes(id);
		toggleFavorite(id);
		player.announceQueue(`${wasFavorite ? 'Unstarred' : 'Starred'} ${track.title}`);
	}

	function moveFavorite(id: string, direction: FavoriteMoveDirection, event: Event | HTMLElement): void {
		const button = event instanceof HTMLElement ? event : event.currentTarget;
		const item = button instanceof HTMLElement ? button.closest('[data-testid="favorite-item"]') : null;
		function recoverFocus(): void {
			const active = document.activeElement;
			if (!(active instanceof HTMLButtonElement) || !item?.contains(active)) return;
			if (active !== button && !active.matches('.nt-favorite-move')) return;
			void tick().then(() => {
				// Only recover focus lost to this render, not focus the user moved elsewhere.
				if (document.activeElement !== document.body && document.activeElement !== active) return;
				const target = active.isConnected && !active.disabled ? active
					: item.isConnected ? item.querySelector<HTMLButtonElement>('.nt-favorite-move:not([disabled])')
						?? item.querySelector<HTMLButtonElement>('button:not([disabled])') : shelfHeading;
				target?.focus({ preventScroll: true });
			});
		}
		const loaded = new Set(items.map((track) => track.id));
		const visible = (ids: readonly string[]) => ids.filter((storedId) => loaded.has(storedId));
		const move = (ids: readonly string[]) => moveFavoriteId(ids, visible(ids), id, direction);
		const displayed = visible(favorites);
		const index = displayed.indexOf(id);
		const crossed = displayed[index + (direction === 'down' ? 1 : -1)];
		if (index === -1 || crossed === undefined) return;
		favoritesAnnouncement = '';
		const track = items.find((candidate) => candidate.id === id);
		recoverFocus();
		editFavorites(move, (before, after) => {
			recoverFocus();
			const ids = visible(after), previous = visible(before);
			const position = ids.indexOf(id), from = previous.indexOf(id);
			const changedSide = (from < previous.indexOf(crossed)) !== (position < ids.indexOf(crossed));
			if (position !== -1 && (position !== from || changedSide)) {
				favoritesAnnouncement = `${track ? displayTitle(track) : id} moved to ${position + 1} of ${ids.length}`;
			}
		}, { id, crossed, direction, loaded });
	}

	function moveFavoriteLabel(track: LibraryItem, direction: FavoriteMoveDirection): string {
		return `Move favorite ${displayTitle(track)} ${direction}`;
	}

	function searchBothFields(): void {
		findScope = 'both';
		// The recovery button only exists under a narrowed scope, so this
		// unmounts the focused button; land focus on the scope selector
		// (the control whose value just changed) instead of <body>.
		void tick().then(() => scopeSelect?.focus({ preventScroll: true }));
	}

	function resetRecentFinds(): void {
		recentFinds = [];
		recentFindsInitialized = false;
		recentFindsAnnouncement = '';
	}

	/**
	 * Announce a recent-find outcome within the 140-char polite cap. A
	 * max-length (120-char) query would breach it verbatim, so the embedded
	 * query is truncated with an ellipsis to fit; short queries announce whole.
	 */
	function announceRecentFind(verb: 'Saved' | 'Applied', query: string): string {
		const middle = ' recent search ';
		const budget = 140 - verb.length - middle.length - '.'.length;
		const shown = query.length > budget ? `${query.slice(0, budget - 1)}…` : query;
		return `${verb}${middle}${shown}.`;
	}

	/**
	 * Record the applied query when it is left. Memory is authoritative once
	 * bootstrapped; before that (or after an auth purge) there is no
	 * account-scoped list to extend, so nothing is recorded. Announces only
	 * a real change, never an empty, duplicate or already-first query.
	 */
	function recordFindQuery(): void {
		if (!recentFindsInitialized) return;
		const next = recordRecentFind(recentFinds, findQuery);
		if (next === recentFinds) return;
		recentFinds = [...next];
		saveRecentFinds(libraryStorage, browserStorage('local'), recentFinds);
		recentFindsAnnouncement = announceRecentFind('Saved', recentFinds[0]);
	}

	function applyRecentFind(query: string): void {
		// Preserve a pending unrecorded query first: a chip mousedown keeps
		// focus in the field (no blur), so record here before replacing it.
		recordFindQuery();
		findQuery = query;
		const next = recordRecentFind(recentFinds, query);
		if (next !== recentFinds) {
			recentFinds = [...next];
			saveRecentFinds(libraryStorage, browserStorage('local'), recentFinds);
		}
		recentFindsAnnouncement = announceRecentFind('Applied', query);
	}

	function clearRecentFinds(): void {
		recentFinds = [];
		saveRecentFinds(libraryStorage, browserStorage('local'), []);
		recentFindsAnnouncement = 'Cleared recent searches.';
		// The focused clear button unmounts with the list; keep focus in the section.
		void tick().then(() => recentFindsEmpty?.focus({ preventScroll: true }));
	}

	function clearFind(): void {
		// Announce real clears only: an already-empty find stays silent.
		if (findQuery !== '') announceBrowse('Search cleared');
		recordFindQuery();
		findQuery = '';
		if (typeof document !== 'undefined') {
			document.getElementById('library-find')?.focus({ preventScroll: true });
		}
	}

	/**
	 * Shelf unstar: remove one id from the full visit state (hidden ids ride
	 * along untouched) and remove that same id from durable storage.
	 * Queue, ordering and refresh are untouched. Focus moves to the next
	 * surviving shelf unstar control, or the shelf heading when none remains.
	 */
	function unstarFromShelf(id: string): void {
		const removedIndex = favoriteTracks.findIndex((item) => item.id === id);
		const track = items.find((item) => item.id === id);
		const title = track ? displayTitle(track) : 'track';
		editFavorites((latest) => latest.filter((favorite) => favorite !== id));
		favoritesAnnouncement = '';
		managementFeedback = `Removed ${title} from favorites.`;
		void tick().then(() => {
			const controls = shelfSection?.querySelectorAll<HTMLButtonElement>('[data-shelf-unstar]');
			const next = controls?.[Math.max(0, Math.min(removedIndex, controls.length - 1))];
			if (next) next.focus({ preventScroll: true });
			else shelfHeading?.focus({ preventScroll: true });
		});
	}

	function requestClearFavorites(): void {
		confirmClear = true;
	}

	/** Cancel is a pure UI reset: no save, queue and favorites untouched. */
	function cancelClearFavorites(): void {
		confirmClear = false;
		managementFeedback = `Clear cancelled. ${trackCountLabel(favorites.length)} kept.`;
		void tick().then(() => clearButton?.focus({ preventScroll: true }));
	}

	/**
	 * Confirmed clear removes every ID in the current scope. Never touches
	 * the auth context, other accounts, the queue or the network.
	 */
	function confirmClearFavorites(): void {
		editFavorites(() => []);
		favoritesAnnouncement = '';
		confirmClear = false;
		managementFeedback = 'Cleared local favorites.';
		void tick().then(() => clearButton?.focus({ preventScroll: true }));
	}

	function focusedLibraryRow(): Element | null {
		if (typeof document === 'undefined') return null;
		return document.activeElement?.closest?.('[data-testid="library-item"]') ?? null;
	}

	/** Playback ID of the library row holding focus, or null when focus is elsewhere. */
	function focusedLibraryRowId(): string | null {
		return focusedLibraryRow()?.getAttribute('data-id') ?? null;
	}

	function preserveTrackFocus(isCurrent: () => boolean): void {
		if (typeof document === 'undefined') return;
		const control = document.activeElement;
		if (!control?.closest?.('[data-testid="library-item"]') || !(control instanceof HTMLElement)) return;
		// Moving a keyed row can drop focus even when its control survives.
		void tick().then(() => {
			if (isCurrent() && control.isConnected && document.activeElement === document.body) {
				control.focus({ preventScroll: true });
			}
		});
	}

	function focusLibraryRecovery(): void {
		const target = [viewSelect, refreshButton].find((element) =>
			element?.isConnected && !element.matches(':disabled'));
		target?.focus({ preventScroll: true });
	}

	/**
	 * After a library row unmounts, land focus on the checkbox of the next
	 * surviving displayed row, else the previous one, else the Show
	 * control. Runs after rendering and only when the removed control took
	 * focus with it (active element fell back to the body), so controls
	 * that remain mounted — including the Clear selection button itself —
	 * and any focus the user has already moved keep it.
	 */
	function focusAfterLibraryRowRemoval(nextKey: string | null, previousKey: string | null, {
		rowAttribute = 'data-id', canRecover
	}: { rowAttribute?: 'data-id' | 'data-library-key'; canRecover?: () => boolean } = {}): void {
		void tick().then(() => {
			if (typeof document === 'undefined' || canRecover?.() === false) return;
			const active = document.activeElement;
			if (active && active !== document.body) return;
			for (const key of [nextKey, previousKey]) {
				if (key === null) continue;
				// Find the row by attribute comparison, never selector
				// interpolation: IDs and occurrence keys are opaque server strings.
				const rowEl = [...document.querySelectorAll('[data-testid="library-item"]')].find(
					(element) => element.getAttribute(rowAttribute) === key
				);
				const target = rowEl?.querySelector<HTMLElement>(
					'input[type="checkbox"]:not([disabled]), button:not([disabled])'
				);
				if (target) {
					target.focus({ preventScroll: true });
					return;
				}
			}
			focusLibraryRecovery();
		});
	}

	function libraryCheckboxClick(event: MouseEvent): void {
		event.stopPropagation();
		extendSelection = event.shiftKey;
	}

	/**
	 * Checkbox activation: Shift extends from the anchor through the
	 * displayed rows (additive, so focus never leaves with a row); a plain
	 * activation, or Shift without a displayed anchor, toggles exactly one
	 * ID. Selection changes announce the count once; no-ops stay silent.
	 */
	function libraryCheckboxChange(id: string, box: HTMLInputElement): void {
		const extend = extendSelection;
		extendSelection = false;
		selectInteractionRow(id, extend);
		// A native toggle the selection did not follow (Shift on a selected
		// anchor) would leave the box out of sync: re-assert the truth.
		box.checked = selectedIds.includes(id);
	}

	function selectInteractionRow(id: string, extend: boolean): void {
		const displayedIds = renderedItems.map((track) => track.id);
		if (extend && rangeAnchorId !== null && displayedIds.includes(rangeAnchorId)) {
			selectedIds = selectRange(selectedIds, displayedIds, rangeAnchorId, id);
		} else {
			// A missing displayed anchor toggles, and can remove the focused row.
			toggleSelectedId(id);
		}
		rangeAnchorId = id;
	}

	function toggleSelectedId(id: string): void {
		// Deselecting inside Selected only unmounts the row; when that row
		// held focus, recover it to a surviving row or the Show control.
		if (view !== 'selected' || !selectedIds.includes(id) || focusedLibraryRowId() !== id) {
			selectedIds = toggleSelected(selectedIds, id);
			return;
		}
		const displayedIds = renderedItems.map((track) => track.id);
		selectedIds = toggleSelected(selectedIds, id);
		const { nextId, previousId } = selectedRowRecoveryIds(displayedIds, id, selectedIds);
		focusAfterLibraryRowRemoval(nextId, previousId);
	}

	function selectDisplayedIds(): void {
		const next = selectAllDisplayed(selectedIds, renderedItems.map((track) => track.id));
		if (next.length === selectedIds.length && next.every((id, index) => id === selectedIds[index])) return;
		selectedIds = next;
	}

	function clearSelectedIds(): void {
		// Selected only removes all rows. Recover only focus stranded by the
		// explicit clear; the mounted Clear selection button keeps its focus.
		const focusLeavesWithRows = view === 'selected' && focusedLibraryRowId() !== null;
		const focusLeavesWithToolbar = typeof document !== 'undefined' &&
			!!document.activeElement?.closest?.('[data-testid="track-selection-toolbar"]');
		const returnId = view === 'selected' ? null : renderedItems.find((track) => selectedIds.includes(track.id))?.id ?? null;
		// Announce real clears only: an already-empty selection stays silent.
		const hadSelection = selectedIds.length > 0;
		selectedIds = clearSelection(selectedIds);
		rangeAnchorId = null;
		if (hadSelection) announceBrowse('Selection cleared');
		if (focusLeavesWithRows || focusLeavesWithToolbar) focusAfterLibraryRowRemoval(returnId, null);
	}

	function appendSelectedIds(): void {
		if (loading) {
			appendOutcome = {
				text: 'Could not add selected tracks while the Library is refreshing. Try again when it finishes.',
				forSelection: selectedIds
			};
			return;
		}
		const queue = queueController.snapshot;
		const result = appendSelection(queue, selectedIds.filter(queueController.hasLibraryTrack), items);
		if (!replaceQueue(result.queue)) return;
		appendOutcome = { text: appendResultLabel(result.added, result.skipped) };
	}


	function startLibraryTrackDrag(event: DragEvent, track: LibraryItem): void {
		draggedLibraryItem = track;
		startTrackDrag(event, interactionIds(track.id));
	}

	function interactionIds(id: string): string[] {
		return projectInteractionIds(id, selectedIds, renderedItems);
	}

	// Re-resolve deferred actions after refresh without substituting another occurrence.
	function occurrenceItems(item: LibraryItem): LibraryItem[] {
		const key = libraryItemKey(item);
		const current = items.find((track) => libraryItemKey(track) === key);
		const others = items.filter((track) => track.id !== item.id);
		return current ? [current, ...others] : others;
	}

	function availableInteractionIds(ids: readonly string[], queued = false, source: readonly LibraryItem[] = items): string[] {
		const queue = queueController.snapshot;
		const surviving = survivingInteractionIds(ids, queued ? queue.tracks : source, loading || libraryUnavailable)
			.filter(queueController.hasLibraryTrack);
		if (!surviving.length) player.announceQueue('That track is no longer available.', true);
		return surviving;
	}

	function missingInteractionLabel(ids: readonly string[], surviving: readonly string[]): string {
		const missing = new Set(ids).size - surviving.length;
		return missing ? ` ${missing} ${missing === 1 ? 'track is' : 'tracks are'} no longer available.` : '';
	}

	async function playLibraryIds(ids: readonly string[], catalogue: readonly LibraryItem[] = items): Promise<void> {
		const queue = queueController.snapshot;
		const surviving = availableInteractionIds(ids, false, catalogue);
		const first = catalogue.find((item) => item.id === surviving[0]);
		if (!first) return;
		const added = surviving.filter((id) => !queue.tracks.some((track) => track.id === id)).length;
		// Play now moves the complete selection, including a previously current
		// member. Only Play next deliberately leaves the current track in place.
		const boundary = queue.tracks.slice(queue.currentIndex + 1).find((track) => !surviving.includes(track.id));
		const base = insertTracks(queue, knownTracks(surviving, catalogue), boundary?.id ?? null);
		const index = base.tracks.findIndex((track) => track.id === first.id);
		const target = base.tracks[index];
		if (!target) return;
		const evidence = queueController.sourceForQueuedPlay(target.id, resolveStreamUrl(target) || resolveStreamUrl({ streamUrl: first?.streamUrl }));
		if (!evidence) return;
		const counts = ids.length > 1 ? `Added ${added}${surviving.length > added ? `, ${surviving.length - added} already queued` : ''}.` : '';
		await media.playSelected(base, index, { ...evidence, isCurrent: () => shareAlive && evidence.isCurrent() }, (counts + missingInteractionLabel(ids, surviving)).trim());
	}

	function appendInteractionIds(ids: readonly string[], source: readonly LibraryItem[] = items): void {
		const queue = queueController.snapshot;
		const surviving = availableInteractionIds(ids, false, source);
		if (!surviving.length) return;
		const result = appendSelection(queue, surviving, source);
		if (!replaceQueue(result.queue)) return;
		player.announceQueue(appendResultLabel(result.added, result.skipped) + missingInteractionLabel(ids, surviving), true);
	}

	function favoriteInteractionIds(ids: readonly string[], remove: boolean, queued: boolean, source: readonly LibraryItem[] = items): void {
		const queue = queueController.snapshot;
		const surviving = availableInteractionIds(ids, queued, source);
		if (!surviving.length) return;
		const targets = new Set(surviving);
		favoritesAnnouncement = '';
		editFavorites((latest) => remove ? latest.filter((id) => !targets.has(id)) : [...new Set([...latest, ...targets])], (before) => {
			const changed = surviving.filter((id) => before.includes(id) === remove).length;
			const already = surviving.length - changed;
			const count = `${changed} ${changed === 1 ? 'track' : 'tracks'}`;
			const track = (queued ? queue.tracks : source).find((track) => track.id === surviving[0]);
			const subject = ids.length === 1 && track ? displayTitle(track) : count;
			favoritesAnnouncement = (remove ? `Removed ${subject} from favorites.`
				: `Starred ${subject}${already ? `; ${already} ${already === 1 ? 'was' : 'were'} already starred` : ''}.`) + missingInteractionLabel(ids, surviving);
		});
		const focusedId = focusedLibraryRowId();
		if (!queued && view === 'favorites' && remove && focusedId !== null && targets.has(focusedId)) {
			focusAfterLibraryRowRemoval(null, null);
		}
	}

	function knownTracks(ids: readonly string[], source: readonly LibraryItem[] = items): Track[] {
		if (loading || libraryUnavailable) return [];
		return ids.flatMap((id) => {
			const item = source.find((item) => item.id === id);
			return item && queueController.hasLibraryTrack(id) ? [queuedTrackFor(item)] : [];
		});
	}

	function queueNextIds(ids: readonly string[], source: readonly LibraryItem[] = items): void {
		const queue = queueController.snapshot;
		const surviving = availableInteractionIds(ids, false, source);
		if (!surviving.length) return;
		const next = insertTracksNext(queue, knownTracks(surviving, source));
		if (next === queue) return;
		if (!replaceQueue(next)) return;
		player.announceQueue('Tracks placed next in the queue.' + missingInteractionLabel(ids, surviving), true);
	}

	function insertQueuedIds(ids: readonly string[], beforeId: string | null): void {
		const queue = queueController.snapshot;
		const source = draggedLibraryItem ? occurrenceItems(draggedLibraryItem) : items;
		draggedLibraryItem = null;
		const next = insertTracks(queue, knownTracks(ids, source), beforeId);
		if (next === queue) return;
		const added = next.tracks.length - queue.tracks.length;
		if (!replaceQueue(next)) return;
		player.announceQueue(added ? `Added ${added} to the queue.` : 'Queue order updated.', true);
	}

	function reorderQueuedIds(ids: readonly string[], beforeId: string | null): void {
		const queue = queueController.snapshot;
		if (loading || libraryUnavailable) return;
		const tracks = ids.flatMap((id) => {
			const track = queue.tracks.find((track) => track.id === id);
			return track ? [track] : [];
		});
		const next = insertTracks(queue, tracks, beforeId);
		if (next === queue) return;
		if (!replaceQueue(next)) return;
		player.announceQueue('Queue order updated.', true);
	}

	function removeQueuedIds(ids: readonly string[]): void {
		const queue = queueController.snapshot;
		if (loading || libraryUnavailable) return;
		let next = queue;
		for (const id of ids) {
			const index = next.tracks.findIndex((track) => track.id === id);
			if (index >= 0) next = removeTrack(next, index);
		}
		if (next === queue) return;
		const removed = queue.tracks.length - next.tracks.length;
		if (!replaceQueue(next)) return;
		player.announceQueue(`${removed} selected ${removed === 1 ? 'track removed' : 'tracks removed'} from queue.`, true);
	}

	function playbackMenuActions(ids: readonly string[], source: () => readonly LibraryItem[] = () => items): MenuAction[] {
		return [
			{ label: 'Play now', run: () => void playLibraryIds(ids, source()) },
			{ label: 'Play next', run: () => queueNextIds(ids, source()) },
			{ label: 'Add to queue', run: () => appendInteractionIds(ids, source()) }
		];
	}

	function openTrackMenu(item: LibraryItem, invoker: HTMLElement, point?: { x: number; y: number }): void {
		if (loading || libraryUnavailable || !items.includes(item)) return;
		const id = item.id;
		const source = (): LibraryItem[] => occurrenceItems(item);
		const ids = interactionIds(id);
		const starred = ids.every((id) => favoriteIds.has(id));
		const actions = playbackMenuActions(ids, source);
		actions.push(
			{ label: `${starred ? 'Unstar' : 'Star'}${ids.length > 1 ? ' all' : ''}`, run: () => favoriteInteractionIds(ids, starred, false, source()) },
			unavailablePlaylistAction
		);
		if (ids.length === 1) actions.push({ label: 'Copy link', run: () => {
			const current = source().find((track) => track.id === id);
			if (current && availableInteractionIds([id]).length) void copyTrackLink(id, current);
		} });
		const control = ids.length === 1 ? likeControls(id) : undefined;
		if (control?.taste) {
			const { set, saved } = control.taste;
			const choices = [['dislike', 'Dislike'], ['hide', 'Hide'], ['ban', 'Ban'],
				['snooze', `Snooze for ${SNOOZE_DAYS} days`]] as const;
			const children: MenuAction[] = choices.map(([signal, label]) => ({
				label, checked: saved === signal, run: () => void set(signal)
			}));
			if (saved) children.push({ label: 'Clear track preference', run: () => void set(null) });
			actions.push({ label: 'Track preferences', disabled: control.pending,
				hint: control.pending ? 'Saving an account change…' : undefined, children });
		}
		const target = invoker.matches('li') ? invoker.querySelector<HTMLElement>('[data-testid="track-more"]') ?? invoker : invoker;
		const label = ids.length > 1 ? `${ids.length} selected tracks` : `Actions for ${displayTitle(item)}`;
		const displayedIds = renderedItems.map((item) => item.id);
		const index = displayedIds.indexOf(id);
		trackMenu = { ...menuAt(target, label, actions), fallbackFocus: () => {
			const surviving = new Set(renderedItems.map((item) => item.id));
			const next = displayedIds.slice(index + 1).find((id) => surviving.has(id)) ?? null;
			const previous = displayedIds.slice(0, index).reverse().find((id) => surviving.has(id)) ?? null;
			focusAfterLibraryRowRemoval(next, previous);
		}, ...point };
	}

	function openFavoriteMenu(id: string, invoker: HTMLElement, point?: { x: number; y: number }): void {
		const index = favoriteTracks.findIndex((track) => track.id === id);
		const track = favoriteTracks[index];
		if (loading || libraryUnavailable || !track) return;
		const target = invoker.matches('li') ? invoker.querySelector<HTMLElement>('[data-testid="favorite-more"]') ?? invoker : invoker;
		const actions = playbackMenuActions([id]);
		for (const direction of ['up', 'down'] as const) {
			if (direction === 'up' ? index === 0 : index === favoriteTracks.length - 1) continue;
			actions.push({ label: direction === 'up' ? 'Move up' : 'Move down', run: () => {
				if (!availableInteractionIds([id]).length || !favoriteIds.has(id)) return;
				moveFavorite(id, direction, target);
			} });
		}
		actions.push(
			{ label: 'Unstar', run: () => {
				if (availableInteractionIds([id]).length && favoriteIds.has(id)) unstarFromShelf(id);
			} },
			unavailablePlaylistAction,
			{ label: 'Copy link', run: () => { if (availableInteractionIds([id]).length) void copyTrackLink(id); } }
		);
		trackMenu = { ...menuAt(target, `Actions for ${displayTitle(track)}`, actions), fallbackFocus: () => {
			if (shelfHeading?.isConnected) shelfHeading.focus({ preventScroll: true });
			else focusLibraryRecovery();
		}, ...point };
	}

	function libraryRowClick(event: MouseEvent, id: string): void {
		if (!event.ctrlKey && !event.metaKey && !event.shiftKey) return;
		if (event.target instanceof Element && event.target.closest('input, .nt-library-copy, .nt-library-star, .nt-library-more')) return;
		event.preventDefault();
		event.stopPropagation();
		selectInteractionRow(id, event.shiftKey);
	}

	function libraryListKey(event: KeyboardEvent): void {
		if (event.target instanceof Element && event.target.closest('input:not([type="checkbox"]), textarea, select, [contenteditable="true"]')) return;
		if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'a') {
			event.preventDefault();
			event.stopPropagation();
			selectDisplayedIds();
		} else if (event.key === ' ' && selectedIds.length > 0 && event.target instanceof Element && (event.target.matches('.nt-library-row') || !event.target.closest('input, button, a'))) {
			const id = event.target.closest('[data-testid="library-item"]')?.getAttribute('data-id');
			if (!id) return;
			event.preventDefault();
			event.stopPropagation();
			selectInteractionRow(id, event.shiftKey);
		}
	}

	function purgeSelection(): void {
		trackMenu = null;
		endTrackDrag();
		selectedIds = createSelection();
		rangeAnchorId = null;
		appendOutcome = null;
	}

	function refresh(): Promise<void> {
		restoreFilterFocus =
			typeof document !== 'undefined' &&
			document.activeElement?.id === 'queue-filter-input';
		return refresher.refresh();
	}

	/**
	 * Button-activated refresh with deterministic focus: the loading branch
	 * unmounts this button, dropping focus to the body. Restore it only when
	 * focus was lost that way — never when the user moved on, and never on
	 * mount/auth/transition refreshes, which do not run through this handler.
	 * Both the list-branch Refresh and the error-branch Retry bind the same
	 * ref, including a Refresh-to-401 landing on Retry. After a successful
	 * collection Retry, Refresh is hidden; return to the selected Library type.
	 */
	async function refreshFromButton(): Promise<void> {
		await refresh();
		// Commit first: only a successful same-account refresh records the
		// preserved query (a failure or auth purge leaves history alone).
		if (!loadError && !libraryUnavailable) recordFindQuery();
		await tick();
		if (document.activeElement === null || document.activeElement === document.body) {
			const replacement = refreshButton && !refreshButton.hidden ? refreshButton
				: libraryTypeGroup?.querySelector<HTMLButtonElement>('button[aria-pressed="true"]');
			replacement?.focus({ preventScroll: true });
		}
	}

	function handleAuthTransition(event: StorageEvent): void {
		if (event.key === LIBRARY_AUTH_TRANSITION_KEY) {
			resetShareAtAuthBoundary();
			clearFavoritesExportFeedback();
			releaseFavoritesDownload();
			clearSignedInEmail();
			// Clear favorites storage BEFORE the refresher revokes the
			// session auth context the scoped key derives from.
			clearFavoritesAtAuthBoundary(browserStorage('session'), browserStorage('local'));
			clearRecentFindsAtAuthBoundary(browserStorage('session'), browserStorage('local'));
			favorites = [];
			favoritesInitialized = false;
			favoritesAnnouncement = '';
			resetRecentFinds();
			queueFilterQuery = '';
			findQuery = '';
			findScope = 'both';
			view = 'all';
			groupByArtist = false;
			groupingAnnouncement = '';
			confirmClear = false;
			managementFeedback = '';
			purgeSelection();
		}
		refresher.handleAuthTransition(event);
	}

	function handleLocalAuthTransition(): void {
		resetShareAtAuthBoundary();
		clearFavoritesExportFeedback();
		releaseFavoritesDownload();
		clearSignedInEmail();
		clearFavoritesAtAuthBoundary(browserStorage('session'), browserStorage('local'));
		clearRecentFindsAtAuthBoundary(browserStorage('session'), browserStorage('local'));
		favorites = [];
		favoritesInitialized = false;
		favoritesAnnouncement = '';
		resetRecentFinds();
		queueFilterQuery = '';
		findQuery = '';
		findScope = 'both';
		view = 'all';
		groupByArtist = false;
		groupingAnnouncement = '';
		confirmClear = false;
		managementFeedback = '';
		purgeSelection();
		refresher.handleLocalAuthTransition();
	}

	let disposeRoute: (() => void) | undefined;
	// Fence route receipts before its template and event handlers are torn down.
	$effect.pre(() => () => {
		const dispose = disposeRoute;
		disposeRoute = undefined;
		dispose?.();
	});

	onMount(() => {
		// Restore only in the browser; SSR always renders Comfortable.
		density = readStoredDensity();
		window.addEventListener('storage', handleAuthTransition);
		// Leaving the page with a query applied (tab close, hard navigation).
		window.addEventListener('pagehide', recordFindQuery);
		const unsubscribeLocal = subscribeLocalAuthTransition(handleLocalAuthTransition);
		const authFenceLifetime = new AbortController();
		subscribeAuthFenceInvalidation(() => accountTrackLikes?.invalidate(), authFenceLifetime.signal);
		// Discard the old shared localStorage snapshot from earlier versions.
		clearSnapshot(browserStorage('local'));
		const releaseFavoriteAction = player.currentFavorite.bind({
			read: (id) => shareAlive && favoritesInitialized && !libraryUnavailable && loadError === null &&
				queueController.hasLibraryTrack(id) && (!librarySession || librarySession.isCurrent()) &&
				favoritesKey(libraryStorage) === favoritesAuthKey
					? { pressed: favoriteIds.has(id), edit: currentFavoriteEdit, loading } : null,
			write: (id) => toggleFavorite(id, true)
		});
		disposeRoute = () => {
			authFenceLifetime.abort();
			releaseFavoriteAction();
			endTrackDrag();
			// Restore only while this page still owns the title; a newer route's title wins.
			if (priorDocumentTitle !== null && document.title === tabTitle) {
				document.title = priorDocumentTitle;
			}
			shareAlive = false;
			queueShare.dispose();
			player.browseCopy.invalidate();
			media.clearShareSeek();
			favoritesExport.destroy();
			refresher.dispose();
			accountTrackLikes?.clear();
			// Client-side navigation away with the query applied.
			recordFindQuery();
			unsubscribeLocal();
			window.removeEventListener('storage', handleAuthTransition);
			window.removeEventListener('pagehide', recordFindQuery);
		};
		void refresh();
	});
</script>

<script module lang="ts">
	import type TrackRowsComponent from './TrackRows.svelte';

	// Keep rows available to server renders that already have a listing.
	const serverTrackRows = import.meta.env.SSR ? (await import('./TrackRows.svelte')).default : undefined;
</script>

<svelte:head>
	<title>{tabTitle}</title>
	<meta name="description" content="Your NNTune library, available even when the API is down." />
</svelte:head>

<main class={memberAlbumView ? 'library-page nt-workbench-page' : 'nt-wrap library-page'} data-density={density} id="main-content">
	{#if memberAlbumView}
		<header class="album-page-heading">
			<div>
				<h1 class="nt-workbench-title">Your Library</h1>
				<p>{albums.length} {albums.length === 1 ? 'album' : 'albums'} · {trackCountLabel(items.length)}</p>
			</div>
			<button class="nt-button nt-button--ghost queue-toggle" type="button" bind:this={overviewToggle} onclick={() => void queueHost?.togglePanel()}>
				<Icon name="list-music" size={18} /> Queue
			</button>
		</header>
	{:else}<h1>Library</h1>{/if}
	<div class="new-playlist"><button class="nt-button nt-button--ghost" type="button" onclick={openCreatePlaylist}><Icon name="plus" size={18} /> Create playlist</button></div>
	<CreatePlaylistDialog />
	{#if PUBLIC_BROWSER_PLAYBACK}
		<div class="private-listening">
			<button class="nt-button nt-button--ghost" class:unavailable={!player.privateListening}
				type="button" disabled={!player.privateListening} aria-pressed={player.privateListening?.enabled}
				aria-disabled={player.privateListening?.pending}
				onclick={() => { if (player.privateListening && !player.privateListening.pending) void player.setPrivateListening(!player.privateListening.enabled); }}>Private listening</button>
			<p aria-live="polite" class:nt-visually-hidden={!player.privateListening?.feedback}>{player.privateListening?.feedback ?? ''}</p>
		</div>
	{/if}
	{#if !memberAlbumView}<div class="nt-library-toolbar">
		<div class="nt-library-density">
			<label for="library-density">Density</label>
			<select id="library-density" value={density} onchange={onDensityChange}>
				<option value="comfortable">Comfortable</option>
				<option value="compact">Compact</option>
			</select>
		</div>

		<div class="nt-library-types" role="group" aria-label="Library type" bind:this={libraryTypeGroup}>
			{#each libraryTypes as [type, label] (type)}
				<button class="nt-button nt-button--ghost" type="button" aria-pressed={type === 'tracks' ? showingTracks : collectionFilter === type}
					onclick={() => { collectionFilter = type; }}>{label}</button>
			{/each}
			{#if albums.length && collectionReceipt}
				<button class="nt-button nt-button--ghost" type="button" aria-pressed={false}
					onclick={() => { collectionFilter = 'saved-albums'; }}>Library albums</button>
			{/if}
		</div>
	</div>{/if}
	{#if collectionFilter === 'albums' && collectionReceipt && !requiresSignIn && !listingUnavailable && favoriteTracks.length}
		<section class="nt-album-favorites" aria-labelledby="album-favorites-heading">
			<header>
				<h2 id="album-favorites-heading">Favorites</h2>
				<a href="/library/liked">Show favorites</a>
			</header>
			<ul role="list">
				{#each favoriteTracks.slice(0, 4) as track (libraryItemKey(track))}
					<li>
						<button type="button" class="nt-button nt-button--ghost" onclick={() => selectTrack(track.id, track)}>
							<strong>{displayTitle(track)}</strong>
							{#if displayArtist(track)}<small>{displayArtist(track)}</small>{/if}
						</button>
					</li>
				{/each}
			</ul>
		</section>
	{/if}
	{#if memberAlbumView}
		{#await import('./AlbumWorkbench.svelte') then { default: AlbumWorkbench }}
			<AlbumWorkbench {albums} favorites={favoriteTracks} {density} bind:query={albumQuery}
				onchangeDensity={onDensityChange} showTracks={() => { collectionFilter = 'tracks'; }}
				play={(tracks) => void playLibraryItems(tracks)} add={appendInteractionIds} like={(ids) => favoriteInteractionIds(ids, false, false)} />
		{:catch}
			<p role="alert">Could not load your albums.</p>
			<button class="nt-button" type="button" onclick={() => { collectionFilter = 'tracks'; }}>Show tracks</button>
		{/await}
		<p class="nt-visually-hidden" aria-live="polite">{favoritesAnnouncement}</p>
	{:else if collectionFilter !== 'tracks' && collectionFilter !== 'saved-albums' && (collectionReceipt || requiresSignIn)}
		{#await import('#lib/library/CollectionBrowser.svelte') then { default: CollectionBrowser }}
			<CollectionBrowser filter={collectionFilter} {requiresSignIn}
				runIfCurrent={collectionReceipt} accountSession={collectionAccount} reverify={refreshFromButton} />
		{:catch}
			<p role="alert">Could not load your collections.</p>
		{/await}
	{:else if !showingTracks && (loading ? items.length > 0 : libraryUnavailable || staleAt)}
		{#if loading}
			<p role="status">Loading your library…</p>
		{:else}
			<p role="status">Library listing is not available yet.</p>
		{/if}
	{/if}

	{#if shareInvalid}
		<p data-testid="library-share-invalid" role="alert">
			Invalid link — choose a track from your library.
		</p>
	{/if}
	<div data-testid="library-share-status" aria-live="polite" aria-atomic="true">{player.browseCopy.feedback.status}</div>
	<p data-testid="library-browse-status" class="nt-visually-hidden" aria-live="polite" aria-atomic="true">{#key browseAnnouncementVersion}{browseAnnouncement}{/key}</p>
	{#if player.browseCopy.feedback.fallbackUrl}
		<div class="nt-library-share-fallback">
			<label for="library-share-url">Track link</label>
			<input
				id="library-share-url"
				data-testid="library-share-fallback"
				aria-describedby="library-share-instructions"
				readonly
				value={player.browseCopy.feedback.fallbackUrl}
			/>
			<p id="library-share-instructions" data-testid="library-share-instructions">
				Select the link and press Ctrl+C or Cmd+C to copy it.
			</p>
		</div>
	{/if}

{#snippet queueShareFeedback()}
	<div data-testid="queue-share-status" aria-live="polite" aria-atomic="true">{#key queueShareOutcome}{queueShareFallbackUrl ? 'Queued track link available to copy manually.' : queueShareStatus}{/key}</div>
	{#if queueShareFallbackUrl}
		<div class="nt-library-share-fallback">
			<label for="queue-share-url">Queued track link</label>
			<input
				id="queue-share-url"
				data-testid="queue-share-fallback"
				aria-describedby="queue-share-instructions"
				readonly
				value={queueShareFallbackUrl}
			/>
			<p id="queue-share-instructions" data-testid="queue-share-instructions">
				Select the link and press Ctrl+C or Cmd+C to copy it.
			</p>
		</div>
	{/if}
{/snippet}

	{#if loading && items.length === 0}
		<p role="status" hidden={!showRecovery}>Loading your library…</p>
	{:else if loadError && items.length === 0}
		<p role="alert" hidden={!showRecovery}>{loadError}</p>
		{#if requiresSignIn}
			<a class="nt-button" href="/login" hidden={!showingTracks}>Sign in</a>
		{/if}
		<button
			class="nt-button"
			type="button"
			hidden={!showRecovery}
			bind:this={refreshButton}
			onclick={() => void refreshFromButton()}
		>
			Retry
		</button>
	{:else}
		<!-- Keep the Tracks DOM and controller state while browsing; the queue stays visible. -->
		<div hidden={!showingTracks}>
		{#if items.length > 0 || staleAt || recoveredFromStale}
			<!-- Update the mounted status so loading, failure and recovery can be announced. -->
			<p role="status" class:nt-visually-hidden={!loading && !staleAt}
				data-testid={!loading && staleAt ? 'library-stale-badge' : undefined}>
				{#if loading}Loading your library…
				{:else if staleAt}{staleLabel(staleAt)}
				{:else if recoveredFromStale}Library refreshed.
				{/if}
			</p>
		{/if}
		{#if loading && staleAt}
			<p data-testid="library-stale-badge">{staleLabel(staleAt)}</p>
		{/if}

		<section data-testid="favorites-section" aria-label="Favorites" bind:this={shelfSection}>
			<h2 tabindex="-1" bind:this={shelfHeading}>Favorites</h2>
			<p data-testid="favorites-announcement" aria-live="polite">{favoritesAnnouncement}</p>
			{#if managementFeedback}
				<p role="status">{managementFeedback}</p>
			{/if}
			{#if favoriteTracks.length === 0}
				<p data-testid="favorites-empty" tabindex="-1">
					No favorites yet. Star a track to pin it here.
				</p>
			{:else}
				<button class="nt-button" type="button" onclick={queueFavorites}>Queue favorites</button>
				<ul>
					{#each favoriteTracks as track, index (libraryItemKey(track))}
						<li class="nt-favorite-item" data-testid="favorite-item" data-id={track.id}
							use:contextMenu={(invoker, point) => openFavoriteMenu(track.id, invoker, point)}>
							<button
								type="button"
								class="nt-favorite-row"
								data-context-menu-longpress
								onclick={() => selectTrack(track.id, track)}
							>
								{displayTitle(track)}
								{#if displayArtist(track)}
									<span> — {displayArtist(track)}</span>
								{/if}
							</button>
							<button
								type="button"
								class="nt-favorite-move"
								aria-label={moveFavoriteLabel(track, 'up')}
								disabled={index === 0}
								onclick={(event) => moveFavorite(track.id, 'up', event)}
							>
								Up
							</button>
							<button
								type="button"
								class="nt-favorite-move"
								aria-label={moveFavoriteLabel(track, 'down')}
								disabled={index === favoriteTracks.length - 1}
								onclick={(event) => moveFavorite(track.id, 'down', event)}
							>
								Down
							</button>
							<button
								type="button"
								class="nt-shelf-unstar"
								data-shelf-unstar
								onclick={() => unstarFromShelf(track.id)}
							>
								<span aria-hidden="true">★</span>
								Unstar {displayTitle(track)}
							</button>
							<button type="button" class="nt-favorite-more" data-testid="favorite-more"
								aria-label={`More actions for ${displayTitle(track)}`} aria-haspopup="menu"
								onclick={(event) => openFavoriteMenu(track.id, event.currentTarget)}
								><svg aria-hidden="true" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="1" /><circle cx="19" cy="12" r="1" /><circle cx="5" cy="12" r="1" /></svg></button>
						</li>
					{/each}
				</ul>
				<div class="nt-favorites-export">
					<div class="nt-favorites-export-actions">
						<button
							class="nt-button"
							type="button"
							data-testid="favorites-export-copy"
							aria-describedby="favorites-export-status"
							onclick={() => void copyFavoritesText()}>Copy favorites as text</button
						>
						<button
							class="nt-button"
							type="button"
							data-testid="favorites-export-download"
							aria-describedby="favorites-export-status"
							onclick={downloadFavoritesM3U}>Download favorites (.m3u)</button
						>
					</div>
					<p id="favorites-export-status" data-testid="favorites-export-status" aria-live="polite">
						{favoritesExportStatusShown}
					</p>
					{#if favoritesExportFallbackShown !== null}
						<label for="favorites-export-fallback-field">Favorites as text</label>
						<textarea
							id="favorites-export-fallback-field"
							data-testid="favorites-export-fallback"
							readonly
							rows="4"
							value={favoritesExportFallbackShown}
							aria-describedby="favorites-export-instructions"
						></textarea>
						<p id="favorites-export-instructions" data-testid="favorites-export-instructions">
							Copy manually: focus the field, select all (Ctrl+A or Cmd+A), then copy (Ctrl+C or
							Cmd+C). On touch screens, long-press the text, select all and choose Copy.
						</p>
					{/if}
				</div>
			{/if}
			<div class="nt-shelf-clear">
				<button
					class="nt-button nt-button--ghost"
					type="button"
					bind:this={clearButton}
					onclick={requestClearFavorites}
				>
					Clear local favorites
				</button>
				{#if confirmClear}
					<p>Clear all local favorites? This cannot be undone.</p>
					<div class="nt-shelf-confirm">
						<button
							class="nt-button nt-button--ghost"
							type="button"
							onclick={cancelClearFavorites}
						>
							Cancel
						</button>
						<button class="nt-button" type="button" onclick={confirmClearFavorites}>
							Yes, clear local favorites
						</button>
					</div>
				{/if}
			</div>
		</section>

		<div class="nt-bulk-queue">
			<button
				class="nt-button nt-bulk-queue-action"
				type="button"
				disabled={bulkDisabled}
				aria-describedby={bulkAllQueued ? 'bulk-queue-hint' : undefined}
				onclick={addDisplayedTracksToQueue}
			>
				Add displayed tracks to queue
			</button>
			{#if bulkAllQueued}
				<p id="bulk-queue-hint">All displayed tracks are already in the queue.</p>
			{/if}
			<button
				class="nt-button nt-bulk-queue-action"
				type="button"
				disabled={playDisplayedDisabled}
				aria-describedby={playDisplayedDisabled ? 'play-displayed-hint' : undefined}
				onclick={() => { if (!playDisplayedDisabled) void playLibraryItems(renderedItems); }}
			>
				Play displayed from the top
			</button>
			{#if playDisplayedDisabled}
				<p id="play-displayed-hint">No displayed tracks to play.</p>
			{/if}
		</div>

		{#if libraryUnavailable}
			<p role="status">Library listing is not available yet.</p>
		{:else if items.length === 0}
			<p role="status">Your library is empty.</p>
		{:else}
			<p data-testid="library-track-count">{trackCountLabel(items.length)}</p>
			<div class="nt-library-find">
				<label for="library-find">Find in loaded tracks</label>
				<input
					id="library-find"
					type="search"
					bind:value={findQuery}
					aria-describedby="library-find-hint"
					onblur={recordFindQuery}
				/>
				<label for="library-find-scope">Search in</label>
				<select id="library-find-scope" bind:this={scopeSelect} bind:value={findScope}>
					<option value="both">Both title and artist</option>
					<option value="title">Title only</option>
					<option value="artist">Artist only</option>
				</select>
				<p id="library-find-hint">
					Searches only the tracks already loaded here, not the remote catalog.
				</p>
				{#if findQuery !== ''}
					<button class="nt-button" type="button" onclick={clearFind}>
						Clear search
					</button>
				{/if}
			</div>
			<!--
				Fixed-height rows (no wrapping chip row, hidden live text): recording
				on blur must not shift the list under a pointer that is mid-click.
			-->
			<section
				class="nt-library-recent-finds"
				data-testid="recent-finds"
				aria-labelledby="recent-finds-heading"
			>
				<div class="nt-recent-find-head">
					<h2 id="recent-finds-heading">Recent searches</h2>
					{#if recentFinds.length > 0}
						<button class="nt-button nt-button--ghost" type="button" onclick={clearRecentFinds}>
							Clear recent searches
						</button>
					{/if}
				</div>
				<p
					class="nt-visually-hidden"
					data-testid="recent-finds-announcement"
					aria-live="polite"
				>
					{recentFindsAnnouncement}
				</p>
				{#if recentFinds.length === 0}
					<p
						class="nt-recent-find-body"
						data-testid="recent-finds-empty"
						tabindex="-1"
						bind:this={recentFindsEmpty}
					>
						No recent searches yet.
					</p>
				{:else}
					<ul class="nt-recent-find-body nt-recent-find-list">
						{#each recentFinds as query (query)}
							<li>
								<!--
									Keep focus in the find field on mousedown: a blur here
									would record a pending query and shift every chip
									before mouseup, so the click would miss its chip.
									applyRecentFind records the pending query instead.
								-->
								<button
									class="nt-recent-find-chip"
									type="button"
									data-testid="recent-find-chip"
									onmousedown={(event) => event.preventDefault()}
									onclick={() => applyRecentFind(query)}
								>
									{query}
								</button>
							</li>
						{/each}
					</ul>
				{/if}
			</section>
			<div class="nt-library-order">
				<label for="library-order">Order tracks</label>
				<select id="library-order" value={order} onchange={onOrderChange} aria-describedby="library-order-hint">
					<option value="original">Original order</option>
					<option value="title">Title A–Z</option>
					<option value="artist">Artist A–Z</option>
					<option value="title-desc">Title Z–A</option>
					<option value="artist-desc">Artist Z–A</option>
				</select>
				<span id="library-order-hint">Changes this list only, not your queue.</span>
			</div>
			<div class="nt-library-view">
				<label for="library-view">Show</label>
				<select id="library-view" bind:this={viewSelect} value={view} onchange={onViewChange}>
					<option value="all">All tracks</option>
					<option value="favorites">Favorites only</option>
					<option value="selected">Selected only</option>
				</select>
			</div>
			<button
				class="nt-button"
				type="button"
				aria-pressed={groupByArtist}
				onclick={toggleArtistGrouping}
			>
				Group by artist
			</button>
			<p aria-live="polite" aria-atomic="true">{groupingAnnouncement}</p>
			<p data-testid="library-find-count" role={loading ? undefined : 'status'}>
				Showing {visibleItems.length} of {items.length} {visibleItems.length === 1 ? 'track' : 'tracks'}{findScope === 'title'
					? ' (title only)'
					: findScope === 'artist'
						? ' (artist only)'
						: ''}
			</p>
			{#if view === 'favorites' && displayedItems.length === 0}
				<p>
					No favorites in this list.
					<button type="button" onclick={showAllTracks}>Show all tracks</button>
				</p>
			{/if}
			{#if view === 'selected' && selectedIds.length === 0}
				<p>
					No tracks selected. Select tracks to review them here.
					<button type="button" onclick={showAllTracks}>Show all tracks</button>
				</p>
			{/if}
			<div class="nt-selection-bar" data-testid="track-selection-toolbar">
				<p data-testid="selection-count" role={loading ? undefined : 'status'}>{selectionCountLabel(selectedIds.length)}</p>
				{#if visibleItems.length > 0}
					<button class="nt-button" type="button" onclick={selectDisplayedIds}>
						Select all
					</button>
				{/if}
				<button class="nt-button" type="button" onclick={() => clearSelectedIds()}>
					Clear selection
				</button>
				<button class="nt-button" type="button" disabled={selectedIds.length === 0}
					onclick={() => queueNextIds(selectedIds)}>Play next</button>
				<button
					class="nt-button"
					type="button"
					disabled={selectedIds.length === 0}
					onclick={() => appendSelectedIds()}
				>
					Append selected
				</button>
				{#await import('#lib/library/SelectionExport.svelte') then { default: SelectionExport }}
					<SelectionExport {items} {selectedIds} />
				{:catch}
					<p role="alert">Could not load selection export.</p>
				{/await}
				<p aria-live="polite" aria-atomic="true" role={appendFeedback ? 'status' : undefined}
					data-testid={appendFeedback ? 'append-result' : undefined}
					class:nt-visually-hidden={!appendFeedback}>{appendFeedback}</p>
				{#if hiddenSelectionCount > 0}
					<p data-testid="selection-hidden-count">
						{hiddenSelectionCount} selected {hiddenSelectionCount === 1 ? 'track is' : 'tracks are'} hidden by this {view === 'all' ? 'find' : 'view'}.
					</p>
				{/if}
			</div>
			{#if displayedItems.length > 0 && visibleItems.length === 0}
				{#if findScope === 'title'}
					<p>No title matches in your loaded tracks.</p>
				{:else if findScope === 'artist'}
					<p>No artist matches in your loaded tracks.</p>
				{:else}
					<p>No matches in your loaded tracks.</p>
				{/if}
				{#if findScope !== 'both'}
					<button class="nt-button" type="button" onclick={searchBothFields}>
						Search both title and artist
					</button>
				{/if}
				<button class="nt-button" type="button" onclick={clearFind}>
					Clear search
				</button>
			{:else}
			<!-- svelte-ignore a11y_no_static_element_interactions: list-scoped shortcuts preserve all native controls and do not add a tab stop. -->
			<div data-testid="library-list" bind:this={libraryList} onkeydown={libraryListKey}>
				{#if trackListFailed && visibleItems.length}
					<p role="alert">Could not load the track list. Reload to try again.</p>
				{:else if groupByArtist}
					{#each artistGroups as group (group.key)}
						<div class="nt-artist-group">
							<h2>{group.label}</h2>
							{@render trackRows(group.items)}
						</div>
					{/each}
				{:else}
					{@render trackRows(visibleItems)}
				{/if}
			</div>
			{/if}
		{/if}
		</div>
	{/if}
	{#snippet queueOverview()}
		{@const start = Math.max(0, queue.currentIndex)}
		<h2 class="nt-workbench-heading">Queue</h2>
		{#each queue.tracks.slice(start, start + 5) as track, offset (track.id)}
			{@const current = offset === 0 && queue.currentIndex >= 0}
			{#if current || offset === Number(queue.currentIndex >= 0)}<p class="nt-workbench-eyebrow">{current ? 'Now playing' : 'Up next'}</p>{/if}
			<button class="queue-preview" class:current aria-current={current ? 'true' : undefined}
				type="button" onclick={() => void playQueuedTrack(track.id)}>
				<Artwork class="nt-queue-preview-art" src={track.artworkUrl ?? libraryArt(items.find(({ id }) => id === track.id) ?? {}, 250)} />
				<span class="nt-cover-card-text"><strong>{displayTitle(track)}</strong><small>{track.artist}</small></span>
			</button>
		{:else}<p>Queue is empty</p>{/each}
	{/snippet}
	<LibraryQueueHost bind:this={queueHost} overview={memberAlbumView ? queueOverview : undefined} {overviewToggle} available={showQueue} {density} dismissMenu={() => playerQueue?.dismissTrackMenu()}>
		{#if showQueue && QueueView}
			<!--
				The queue panel stays mounted across background refreshes (its
				rows remain readable while the new list loads), but its four
				live statuses suspend while loading so the inline loading
				indicator keeps the single-status transient the ordering specs
				pin with an unfiltered role query. Content, controls and
				focus are untouched; the roles return with the fresh list.
			-->
			<QueueView
				bind:this={playerQueue}
				state={queue}
				announcement={player.queueAnnouncement.text}
				announcementVersion={player.queueAnnouncement.version}
				{favoriteIds}
				{likeControls}
				ontogglefavorite={listingUnavailable ? undefined : toggleQueuedFavorite}
				onfavoriteids={listingUnavailable ? undefined : (ids, remove) => favoriteInteractionIds(ids, remove, true)}
				bind:filterQuery={queueFilterQuery}
				liveRegions={!loading}
				confirmDestructive
				confirmGeneration={queueConfirmGeneration}
				onnext={media.nextFromQueue}
				onshuffle={() => replaceQueue(shuffleUpcoming(queueController.snapshot))}
				onmove={player.moveQueuedTrack}
				oninsert={insertQueuedIds}
				interactionsUnavailable={listingUnavailable}
				onmenufocusfallback={focusLibraryRecovery}
				onreorder={listingUnavailable ? undefined : reorderQueuedIds}
				onplaynextids={queueNextIds}
				onremoveids={removeQueuedIds}
				onplaynext={(index) => replaceQueue(playNext(queueController.snapshot, index))}
				onremove={player.removeQueuedTrack}
				onclear={player.clearQueuedTracks}
				onselect={selectQueuedTrack}
				onplaynow={(id) => void playQueuedTrack(id)}
				oncopylink={(id) => void queueShare.copy(id)}
				onkeepcurrentandupcoming={trimPreviousTracks}
				onclearupcoming={trimUpcomingTracks}
			/>
		{:else if showQueue}
			<h2 tabindex="-1" data-queue-heading>Queue</h2>
			{#if queuePending && queueLoadFailed}
				<p role="alert">Could not load the queue controls. Reload to try again.</p>
			{:else}
				<p data-testid="now-playing" role={!loading ? 'status' : undefined}>
					{queuePending ? 'Loading queue…' : 'Queue is empty'}
				</p>
			{/if}
			{#if !queuePending}<p data-testid="queue-position">Queue selection: Queue is empty</p>{/if}
			<p data-testid="queue-announcement" role={!loading ? 'status' : undefined}>
				{#key player.queueAnnouncement.version}{player.queueAnnouncement.text}{/key}
			</p>
			<button type="button" data-testid="player-next" disabled>Next</button>
			<button type="button" data-testid="queue-reveal-current" disabled>Show current track</button>
			<ShuffleUpcoming state={queue} liveRegions={!loading} />
			<QueueFilter bind:filterQuery={queueFilterQuery} />
			{#if !queuePending}<p data-testid="queue-filter-count" role={!loading ? 'status' : undefined}>
					0 of 0 tracks
				</p>{/if}
			<ol class="nt-empty-queue" aria-label="Playback queue" data-testid="queue-drop-target"
				data-accepts-tracks="" ondragover={dragOverEmptyQueue} ondrop={dropOnEmptyQueue}></ol>
			<button type="button" disabled>Keep current and upcoming</button>
			<button type="button" disabled>Clear upcoming</button>
			{#if !queuePending}<p data-testid="queue-empty-focus" tabindex="-1">Queue is empty</p>{/if}
			<button type="button" disabled>Clear queue</button>
			<p data-testid="queue-confirm-feedback" aria-live={!loading ? 'polite' : undefined}></p>
		{/if}
		{@render queueShareFeedback()}
		{#if showQueue}
			{#await import('#lib/player/QueueExport.svelte') then { default: QueueExport }}
				<QueueExport {queue} authGeneration={queueExportAuthGeneration} {loading} />
			{:catch}
				<p role="alert">Could not load queue export.</p>
			{/await}
		{/if}
	</LibraryQueueHost>

	{#if (!loading && !loadError) || items.length > 0}
		<button
			class="nt-button nt-button--ghost"
			type="button"
			hidden={!showRefresh}
			bind:this={refreshButton}
			onclick={() => void refreshFromButton()}
		>
			{staleAt || (!showingTracks && libraryUnavailable) ? 'Retry' : 'Refresh'}
		</button>
	{/if}
	{#if accountTrackLikes?.feedback}<p role="status">{accountTrackLikes.feedback}</p>{/if}

	{#if initialListingSettled}
		<!-- The listing grows above Usage on first load. Mount Usage at its
			final position, then keep it visible through refreshes. -->
		<section aria-label="Usage">
			<h2>Usage</h2>
			<p data-testid="usage-meter">
				Usage information is not available yet.
			</p>
		</section>
	{/if}

	{#if overLimit}
		<p data-testid="plan-limit-notice" role="alert">
			You are over your plan limit — streaming is paused until the next cycle or an upgrade.
		</p>
	{/if}

	{#if !loading && !loadError && !libraryUnavailable && items.length > 0}
		<div class="nt-library-repeat">
			<label for="library-repeat">Repeat</label>
			<select id="library-repeat" data-testid="player-repeat" value={$repeat} onchange={onRepeatChange}>
				<option value="off">Off</option>
				<option value="one">One</option>
				<option value="queue">Queue</option>
			</select>
			<p data-testid="repeat-status" role="status" aria-atomic="true">Repeat: {$repeat === 'off' ? 'Off' : $repeat === 'one' ? 'One' : 'Queue'}</p>
		</div>
	{/if}
</main>

{#if trackMenu && TrackMenu}
	{#key trackMenu}
		<TrackMenu request={trackMenu} onclose={() => (trackMenu = null)} />
	{/key}
{/if}

{#snippet trackRows(tracks: LibraryItem[])}
	{@const TrackRows = loadedTrackRows ?? serverTrackRows}
	{#if TrackRows}
		<TrackRows
			{tracks} {queuedIds} {selectedIds} {favoriteIds} {likeControls}
			onrowclick={libraryRowClick}
			onselectionclick={libraryCheckboxClick}
			onselectionchange={libraryCheckboxChange}
			ontrackdragstart={startLibraryTrackDrag}
			ontrackdragend={() => { draggedLibraryItem = null; }}
			ontrackplay={(track) => selectTrack(track.id, track)}
			ontrackmenu={openTrackMenu}
			oncopylink={(track) => void copyTrackLink(track.id, track)}
			ontogglefavorite={toggleFavorite}
		/>
	{:else if tracks.length}
		<div class="nt-track-list-placeholder" aria-hidden="true" style:--nt-track-count={tracks.length}></div>
	{/if}
{/snippet}

<style>
	.nt-empty-queue { min-height: 48px; }
	:global(html[data-track-dragging='library']) .nt-empty-queue { outline: 2px dashed var(--nt-accent); }
	.queue-preview { display: flex; align-items: center; gap: .52rem; inline-size: 100%; padding: .42rem; border: 1px solid transparent; border-radius: .51rem; background: transparent; color: var(--nt-fg); text-align: start; cursor: pointer; }
	.queue-preview.current { background: var(--nt-accent-tint); border-color: color-mix(in srgb, var(--nt-accent) 25%, var(--nt-border)); }
	.queue-preview:hover { background: var(--nt-surface-hover); }
	.queue-preview :global(.nt-queue-preview-art) { flex: 0 0 2rem; inline-size: 2rem; block-size: 2rem; object-fit: cover; border-radius: .35rem; }
	.queue-preview .nt-cover-card-text { min-inline-size: 0; padding: 0; }
	.library-page { inline-size: 100%; }
	.library-page h1:not(.nt-workbench-title) { font-size: clamp(1.8rem, 1.4rem + 2vi, 2.9rem); margin-block: var(--nt-space-4); }
	.private-listening button { display: block; }
	.private-listening .unavailable { visibility: hidden; }
	.new-playlist { margin-block-end: .85rem; }
	.album-page-heading { display: flex; justify-content: space-between; align-items: end; gap: .75rem; margin-block-end: 1.25rem; }
	.album-page-heading p { margin: .42rem 0 0; color: var(--nt-fg-muted); font-size: .88rem; }
	.queue-toggle {
		display: inline-flex; align-items: center; gap: .48rem; min-block-size: 2.36rem;
		padding: 0 .8rem; border-radius: .55rem; background: var(--nt-bg-raised); font: 700 .81rem var(--nt-font); cursor: pointer;
	}
	@media (width <= 40rem) {
		.album-page-heading { align-items: center; margin-block-end: .85rem; }
		.album-page-heading p { font-size: .76rem; }
		.queue-toggle { min-block-size: 2.44rem; padding-inline: .53rem; font-size: .75rem; }
	}
	.nt-library-toolbar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--nt-space-2) var(--nt-space-4);
	}
	.nt-album-favorites { margin-block: var(--nt-space-3); }
	.nt-album-favorites header { display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; }
	.nt-album-favorites h2 { margin: 0; }
	.nt-album-favorites ul {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: var(--nt-space-2);
		list-style: none;
		padding: 0;
	}
	.nt-album-favorites button {
		display: grid;
		inline-size: 100%;
		min-block-size: var(--nt-control);
		background: var(--nt-bg-raised);
		text-align: start;
		overflow-wrap: anywhere;
	}
	.nt-album-favorites small { color: var(--nt-fg-muted); }
	.nt-favorite-more { font: inherit; padding: var(--nt-space-2); }
	[data-context-menu-longpress] { -webkit-touch-callout: none; user-select: none; }
	@media (pointer: coarse) {
		.nt-favorite-more, .nt-favorite-row, .nt-favorite-move, .nt-shelf-unstar { min-width: 48px; min-height: 48px; }
	}

	.nt-visually-hidden {
		position: absolute;
		width: 1px;
		height: 1px;
		margin: -1px;
		padding: 0;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
		border: 0;
	}
	main, :global(.nt-library-queue) {
		--nt-library-row-padding: 0.25rem;
	}
	.library-page { --nt-library-track-content-height: 3rem; }
	.nt-track-list-placeholder {
		--nt-track-row-height: calc(var(--nt-library-track-content-height) + 2 * var(--nt-library-row-padding));
		margin-block: 1em;
		min-block-size: calc(var(--nt-track-row-height) * var(--nt-track-count));
		background: repeating-linear-gradient(to bottom, transparent 0 .4rem,
			var(--nt-bg-raised) .4rem calc(var(--nt-track-row-height) - .4rem),
			transparent calc(var(--nt-track-row-height) - .4rem) var(--nt-track-row-height));
	}
	main[data-density='compact'], :global(.nt-library-queue[data-density='compact']) {
		--nt-library-row-padding: 0;
	}
	.nt-library-repeat {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: var(--nt-space-2) var(--nt-space-3);
		margin-block: var(--nt-space-3);
	}
	.nt-library-repeat select {
		max-width: 100%;
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}
	.nt-library-repeat select:focus-visible {
		outline: 2px solid var(--nt-accent);
		outline-offset: 2px;
	}
	.nt-library-types {
		display: flex;
		flex-wrap: wrap;
		gap: var(--nt-space-2);
		margin-block: var(--nt-space-3);
	}
	.nt-library-types [aria-pressed='true'] {
		background: var(--nt-fg);
		color: var(--nt-bg);
	}
	.nt-button[hidden] { display: none; }
	.nt-library-density {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: var(--nt-space-2) var(--nt-space-3);
	}
	.nt-library-density select {
		max-width: 100%;
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}
	/* Density only changes row whitespace, never the controls or their order.
	 * The ancestor scope keeps the shared queue's other hosts unchanged. */
	:global(.nt-library-queue .queue-row) {
		padding-block: var(--nt-library-row-padding);
	}
	:global(.nt-library-queue .queue-row button:not(.queue-star, .nt-track-like, .queue-grip, .queue-more)) {
		min-width: 24px;
		min-height: 24px;
	}
	.nt-library-find {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: var(--nt-space-2) var(--nt-space-3);
	}
	.nt-library-find input {
		box-sizing: border-box;
		width: min(100%, 20rem);
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}
	.nt-library-find select {
		max-width: 100%;
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}
	.nt-library-find p {
		flex-basis: 100%;
		margin: 0;
		color: var(--nt-fg-muted);
	}
	.nt-library-order {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: var(--nt-space-2) var(--nt-space-3);
	}
	.nt-library-order select {
		max-width: 100%;
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}
	.nt-library-order span {
		color: var(--nt-fg-muted);
	}
	.nt-bulk-queue {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: var(--nt-space-2) var(--nt-space-3);
		margin-block: var(--nt-space-2);
	}
	.nt-bulk-queue-action {
		display: inline-flex;
		align-items: center;
		min-height: 2.75rem;
	}
	.nt-bulk-queue p {
		margin: 0;
		color: var(--nt-fg-muted);
	}
	.nt-library-view {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: var(--nt-space-2) var(--nt-space-3);
	}
	.nt-library-view select {
		max-width: 100%;
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}
	.nt-favorite-item {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		padding: 0;
	}
	.nt-favorite-row, .nt-shelf-unstar { overflow-wrap: anywhere; }
	.nt-favorite-row {
		display: block;
		flex: 1 1 auto;
		min-width: 0;
		text-align: left;
		background: none;
		border: 0;
		padding: 0.5rem 0.75rem;
		cursor: pointer;
		font: inherit;
		color: inherit;
	}
	.nt-favorite-move {
		flex: 0 0 auto;
		background: none;
		border: 0;
		padding: 0.5rem 0.5rem;
		cursor: pointer;
		font: inherit;
		color: inherit;
	}
	.nt-favorite-move:disabled {
		cursor: default;
		opacity: 0.4;
	}
	.nt-shelf-unstar {
		flex: 0 0 auto;
		max-width: 100%;
		background: none;
		border: 0;
		padding: 0.5rem 0.75rem;
		cursor: pointer;
		font: inherit;
		color: inherit;
		text-align: left;
	}
	.nt-library-recent-finds {
		margin-block: var(--nt-space-2);
	}
	.nt-recent-find-head {
		display: flex;
		flex-wrap: nowrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--nt-space-2);
		min-height: 2.75rem;
	}
	.nt-recent-find-head h2 {
		font-size: 1rem;
		margin: 0;
	}
	.nt-recent-find-body {
		display: flex;
		align-items: center;
		min-height: 3.25rem;
		margin: 0;
	}
	.nt-recent-find-list {
		flex-wrap: nowrap;
		gap: var(--nt-space-2);
		list-style: none;
		padding: 4px;
		overflow-x: auto;
	}
	.nt-recent-find-list li {
		flex: 0 0 auto;
		max-width: 100%;
	}
	.nt-visually-hidden {
		position: absolute;
		width: 1px;
		height: 1px;
		margin: -1px;
		padding: 0;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
	}
	.nt-recent-find-chip {
		min-width: 2.75rem;
		min-height: 2.75rem;
		max-width: 16rem;
		padding: var(--nt-space-1) var(--nt-space-3);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
		cursor: pointer;
	}
	.nt-recent-find-chip:focus-visible {
		outline: 2px solid var(--nt-accent);
		outline-offset: 2px;
	}
	.nt-shelf-clear {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: var(--nt-space-2);
	}
	.nt-shelf-confirm {
		display: flex;
		flex-wrap: wrap;
		gap: var(--nt-space-2) var(--nt-space-3);
	}
	.nt-favorites-export {
		margin-block: var(--nt-space-3);
	}
	.nt-favorites-export-actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--nt-space-2) var(--nt-space-3);
	}
	.nt-favorites-export-actions .nt-button {
		min-height: 2.75rem;
		max-width: 100%;
	}
	.nt-favorites-export p {
		margin-block: var(--nt-space-2);
	}
	.nt-favorites-export textarea {
		display: block;
		width: 100%;
		min-width: 0;
		max-width: 100%;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}
	.nt-selection-bar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--nt-space-2) var(--nt-space-3);
	}
	.nt-selection-bar p {
		margin: 0;
	}
	.nt-selection-bar [data-testid='append-result'] {
		flex-basis: 100%;
	}
	.nt-artist-group h2 {
		overflow-wrap: anywhere;
	}
	.nt-library-share-fallback {
		margin-block: var(--nt-space-3);
	}
	.nt-library-share-fallback input {
		display: block;
		width: 100%;
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}
</style>
