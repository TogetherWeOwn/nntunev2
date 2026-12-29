<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { ApiError, type TrackRequest } from '../api/client.js';
	import { readNewReleases, releaseLine, type CatalogueRelease } from '../catalogue/new-releases.js';
	import { browserStorage } from '../library/cache.js';
	import { artAt, artUrl } from '../library/art.js';
	import { ensureLibraryScope } from '../library/scope.js';
	import { saved } from '../library/saved.svelte.js';
	import { listener, type ListenerOwner } from '../listener/index.svelte.js';
	import Artwork from '../player/Artwork.svelte';
	import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
	import { requestAlbumHref } from '../trackRequests.js';
	import { loadSeenAt, loadSeenReleases, rememberReleases, saveSeenAt, saveSeenReleases, unreadCount, unreadReleases } from './whats-new.js';

	let releases = $state.raw<CatalogueRelease[] | null>(null);
	let ready = $state.raw<TrackRequest[] | null>(null);
	let seenAt = $state<number | null | undefined>(null);
	let seenReleases = $state.raw<string[] | null | undefined>(null);
	let firstAt = $state<number | null>(null);
	let firstReleases = $state.raw<string[] | null>(null);
	const history = $derived({ at: seenAt ?? firstAt, releases: seenReleases ?? firstReleases });
	let since = $state.raw<typeof history | null>(null);
	let loaded = $state(false);
	let open = false;
	let requestsPending = false;
	const id = $props.id();
	let abort: AbortController | undefined;
	let activeOwner: ListenerOwner | undefined;

	function clearData() {
		releases = ready = seenAt = seenReleases = firstAt = firstReleases = since = null;
		loaded = false;
	}

	$effect(() => listener.onSwitch((reason, retired) => {
		if (reason === 'expired' && (!retired || retired !== activeOwner)) return;
		abort?.abort();
		activeOwner = undefined;
		requestsPending = false;
		clearData();
		if (open) void refresh(true, true);
		else if (untrack(() => following)) void refresh(false, true);
	}));

	const requestTime = (row: TrackRequest) => (row.resolved_at ?? 0) * 1000;
	const unread = $derived(unreadReleases((releases ?? []).map((row) => row.mbid), history.releases) + unreadCount((ready ?? []).map(requestTime), history.at));
	const freshRelease = (release: CatalogueRelease) => since?.releases != null && !since.releases.includes(release.mbid);
	const freshRequest = (row: TrackRequest) => since?.at != null && requestTime(row) > since.at;
	const following = $derived(saved.list('artist').length > 0);

	async function readReady(owner: ListenerOwner, signal: AbortSignal) {
		try {
			const binding = await owner.api.readSessionBinding(signal);
			const summary = await owner.boundApi(binding).readTrackRequests(signal);
			if (summary.binding !== binding) return null;
			return summary.requests.filter((row) => row.status === 'fulfilled' && (!row.progress || row.progress === 'ready')).sort((a, b) => requestTime(b) - requestTime(a)).slice(0, 5);
		} catch (cause) {
			return cause instanceof ApiError && cause.status === 404 ? [] : null;
		}
	}

	async function refresh(withRequests: boolean, readOnly = false) {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		const readRequests = (requestsPending ||= withRequests);
		await read(readRequests, signal, readOnly).catch(() => {});
		if (signal.aborted) return;
		requestsPending = false;
		if (readRequests) loaded = true;
	}

	async function read(withRequests: boolean, signal: AbortSignal, readOnly = false) {
		await ensureLibraryScope();
		if (activeOwner && !activeOwner.isCurrent()) clearData();
		activeOwner = undefined;
		const owner = await listener.acquire(signal, { readOnly });
		if (!owner || signal.aborted) return;
		activeOwner = owner;
		const artists = saved.list('artist').slice(0, 50).map((row) => row.id);
		const [feed, requests] = await Promise.all([
			artists.length
				? Promise.all([readNewReleases(owner, { artists, limit: 8 }, signal), catalogueVisibility.playableOnly()]).then(([page, playableOnly]) => (playableOnly ? page.items.filter((row) => row.available) : page.items), () => null)
				: [],
			withRequests ? readReady(owner, signal) : ready
		]);
		if (signal.aborted || !owner.isCurrent()) return;
		releases = following ? feed : [];
		ready = requests;
		const session = browserStorage('session');
		seenAt ??= loadSeenAt(session);
		seenReleases ??= loadSeenReleases(session);
		// Keep the first feed in memory until storage confirms there's no saved history.
		if (seenAt == null) {
			firstAt ??= Date.now();
			if (seenAt === null) saveSeenAt(session, (seenAt = firstAt));
		}
		if (seenReleases == null && releases) {
			firstReleases ??= rememberReleases(null, releases.map((row) => row.mbid));
			if (seenReleases === null) saveSeenReleases(session, (seenReleases = firstReleases));
		}
		if (open) markSeen();
	}

	function markSeen() {
		const session = browserStorage('session');
		saveSeenAt(session, (seenAt = Date.now()));
		if (releases) saveSeenReleases(session, (seenReleases = rememberReleases(history.releases, releases.map((row) => row.mbid))));
	}

	async function toggled(event: ToggleEvent) {
		open = event.newState === 'open';
		if (!open) return;
		if (activeOwner && !activeOwner.isCurrent()) {
			clearData();
			activeOwner = undefined;
		}
		try {
			await ensureLibraryScope();
		} catch {
			if (open) loaded = true;
			return;
		}
		if (!open) return;
		if (activeOwner && !activeOwner.isCurrent()) {
			clearData();
			activeOwner = undefined;
		}
		const session = browserStorage('session');
		seenAt ??= loadSeenAt(session);
		seenReleases ??= loadSeenReleases(session);
		since = history;
		markSeen();
		void refresh(true);
	}

	$effect(() => {
		void catalogueVisibility.version;
		if (following) untrack(() => void refresh(false));
		else untrack(() => (releases &&= []));
	});
	onDestroy(() => { abort?.abort(); });
</script>

<button type="button" class="bell" popovertarget={id} aria-label={unread ? `What’s new, ${unread} unread` : 'What’s new'}>
	<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" focusable="false" aria-hidden="true"><path d="M6 9a6 6 0 0 1 12 0c0 5 2 6 2 6H4s2-1 2-6" /><path d="M10 20a2 2 0 0 0 4 0" /></svg>
	{#if unread}<span class="dot" aria-hidden="true"></span>{/if}
</button>

<div {id} popover="auto" class="panel" role="dialog" aria-label="What’s new" ontoggle={toggled}>
	<section aria-labelledby="{id}-feed">
		<h2 id="{id}-feed">New from artists you follow</h2>
		{#if !following}
			<p>Follow artists to see their new releases here</p>
		{:else if releases === null}
			<p>{loaded ? 'Couldn’t load new releases.' : 'Loading…'}</p>
		{:else if !releases.length}
			<p>No new releases from the artists you follow yet.</p>
		{:else}
			<ul>
				{#each releases as release (release.mbid)}
					<li>
						<a href={`/album/${release.mbid}`}>
							<Artwork src={artAt(release.art_url, 250)} sizes="2.5rem" alt="" class="thumb" />
							<span class="text"><strong>{release.title}</strong><small>{releaseLine(release)}</small></span>
							{#if freshRelease(release)}<span class="new">New</span>{/if}
						</a>
					</li>
				{/each}
			</ul>
		{/if}
	</section>
	<section aria-labelledby="{id}-ready">
		<h2 id="{id}-ready">Requests ready to play</h2>
		{#if ready === null}
			<p>{loaded ? 'Couldn’t load your requests.' : 'Loading…'}</p>
		{:else if !ready.length}
			<p>Songs you request show up here once they’re ready.</p>
		{:else}
			<ul>
				{#each ready as row (row.id)}
					<li>
						<a href={requestAlbumHref(row) ?? '/requests'}>
							<Artwork src={row.kind === 'release' ? artUrl('release', row.mbid, 250) : null} sizes="2.5rem" alt="" class="thumb" />
							<span class="text"><strong>{row.title}</strong><small>{row.artist_name ?? 'Ready to play'}</small></span>
							{#if freshRequest(row)}<span class="new">New</span>{/if}
						</a>
					</li>
				{/each}
			</ul>
		{/if}
	</section>
</div>

<style>
	.bell { position: relative; display: grid; flex: none; place-items: center; inline-size: var(--nt-control); min-block-size: var(--nt-control); padding: 0; border: 0; border-radius: 50%; background: var(--nt-shell-elevated); color: var(--nt-fg); cursor: pointer; }
	.bell:hover { background: var(--nt-shell-hover); }
	.dot { position: absolute; inset: 0.45rem 0.45rem auto auto; inline-size: 0.5rem; block-size: 0.5rem; border-radius: 50%; background: var(--nt-accent); box-shadow: 0 0 0 2px var(--nt-shell-elevated); }
	.panel { inset: calc(var(--nt-topbar-h) + var(--nt-space-px-4)) var(--nt-space-px-8) auto auto; inline-size: min(24rem, calc(100vw - 1rem)); max-block-size: calc(100dvh - var(--nt-topbar-h) - 1.5rem); margin: 0; padding: var(--nt-space-px-8); overflow-y: auto; border: 1px solid var(--nt-border); border-radius: var(--nt-radius-pane); background: var(--nt-bg-raised); color: var(--nt-fg); box-shadow: var(--nt-shadow-overlay); }
	.panel:popover-open { display: grid; gap: var(--nt-space-px-16); }
	h2 { margin: 0 0 var(--nt-space-px-4); padding-inline: var(--nt-space-px-8); font-size: var(--nt-text-base); font-weight: var(--nt-weight-strong); }
	p { margin: 0; padding-inline: var(--nt-space-px-8); color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	ul { display: grid; margin: 0; padding: 0; list-style: none; }
	li a { display: flex; align-items: center; gap: var(--nt-space-px-12); padding: var(--nt-space-px-8); border-radius: var(--nt-radius-md); color: inherit; text-decoration: none; }
	li a:hover { background: var(--nt-shell-hover); }
	.panel :global(.thumb) { flex: none; inline-size: 2.5rem; block-size: 2.5rem; object-fit: cover; border-radius: var(--nt-radius-sm); }
	.text { display: grid; flex: 1; min-inline-size: 0; }
	.text > * { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	small { color: var(--nt-fg-muted); font-size: var(--nt-text-xs); }
	.new { flex: none; padding: var(--nt-space-px-2) var(--nt-space-px-8); border-radius: var(--nt-radius-pill); background: var(--nt-accent); color: var(--nt-accent-fg); font-size: var(--nt-text-xs); font-weight: var(--nt-weight-strong); }
	@media (pointer: coarse) { .bell { min-block-size: var(--nt-target-coarse); inline-size: var(--nt-target-coarse); } }
</style>
