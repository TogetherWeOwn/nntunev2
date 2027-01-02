<script lang="ts">
	import { onMount } from 'svelte';
	import { browserStorage, invalidateLibraryCache } from '#lib/library/cache.js';
	import { favoritesKey, loadFavorites, updateStoredFavorites } from '#lib/library/favorites.js';
	import { mountLibraryRefresher } from '#lib/library/mount-refresher.js';
	import { createLibraryRefresher, type LibraryRefreshUpdate } from '#lib/library/refresh.js';
	import { getAppPlayer } from './appPlayerContext.js';
	import CurrentTrackFavorite from './CurrentTrackFavorite.svelte';

	const { currentFavorite, queue } = getAppPlayer();
	const local = browserStorage('local');
	let listing = $state.raw<{
		current: LibraryRefreshUpdate['isCurrent'];
		run: NonNullable<LibraryRefreshUpdate['runIfCurrent']>;
		storage: NonNullable<LibraryRefreshUpdate['storageScope']>;
		key: string;
		tracks: ReadonlySet<string>;
	}>();
	let ids = $state.raw<string[]>([]);
	let edit = $state(0);
	let feedback = $state('');

	const refresher = createLibraryRefresher({
		sessionStorage: () => browserStorage('session'),
		invalidateLibraryCache,
		onStateChange: ({ items }, { isCurrent, runIfCurrent, storageScope }) => {
			listing = undefined;
			ids = [];
			feedback = '';
			const key = favoritesKey(storageScope ?? null);
			if (runIfCurrent && storageScope && key)
				void runIfCurrent(() => {
					listing = {
						current: isCurrent,
						run: runIfCurrent,
						storage: storageScope,
						key,
						tracks: new Set(items.map(({ id }) => id))
					};
					ids = loadFavorites(storageScope, local);
					edit++;
				});
		}
	});

	const canEdit = (owner: NonNullable<typeof listing>, id: string) =>
		listing === owner &&
		owner.current() &&
		favoritesKey(owner.storage) === owner.key &&
		owner.tracks.has(id) &&
		queue.hasLibraryTrack(id);

	onMount(() => {
		const unmount = mountLibraryRefresher(refresher);
		const release = currentFavorite.bind({
			read: (id) =>
				listing && canEdit(listing, id)
					? { pressed: ids.includes(id), edit, loading: false }
					: null,
			async write(id) {
				const owner = listing;
				if (!owner || !canEdit(owner, id)) return null;
				const remove = ids.includes(id);
				const apply = (values: string[]) =>
					remove ? values.filter((value) => value !== id) : [...new Set([...values, id])];
				const selection = queue.selectionGeneration;
				const attempt = ++edit;
				const current = () =>
					canEdit(owner, id) && edit === attempt && queue.selectionGeneration === selection;
				feedback = '';
				ids = apply(ids);
				let applied = false;
				const saved = await updateStoredFavorites(
					owner.storage,
					local,
					owner.key,
					(latest) => ((applied = canEdit(owner, id) && edit === attempt) ? apply(latest) : latest),
					undefined,
					owner.run
				).catch(() => null);
				if (listing === owner && owner.current() && edit === attempt) {
					ids = saved ?? loadFavorites(owner.storage, local);
					if (!saved && current()) feedback = 'Could not save your favorite.';
				}
				return saved && applied && current() ? 'saved' : null;
			}
		});
		return () => {
			release();
			unmount();
		};
	});
</script>

<svelte:window
	onstorage={({ key }) => {
		if (listing?.current() && (key === null || key === listing.key)) {
			ids = loadFavorites(listing.storage, local);
			edit++;
		}
	}}
/>

<CurrentTrackFavorite {currentFavorite} snapshot={$queue} compact />
<p class="nt-visually-hidden" role="status">{feedback}</p>
