<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError, type TrackRequest } from '../api/client.js';
	import { observeAccountSession, type AccountSession } from '../auth-fence.js';
	import { readNewReleases, releaseLine, type CatalogueRelease } from '../catalogue/new-releases.js';
	import { browserStorage } from '../library/cache.js';
	import { artAt, artUrl } from '../library/art.js';
	import { ensureLibraryScope } from '../library/scope.js';
	import { saved } from '../library/saved.svelte.js';
	import Artwork from '../player/Artwork.svelte';
	import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
	import { requestLibraryHref } from '../trackRequests.js';
	import { loadSeenAt, loadSeenReleases, rememberReleases, saveSeenAt, saveSeenReleases, unreadCount, unreadReleases } from './whats-new.js';

	// Both lists are null until read, and stay null when a read fails; `loaded` tells those apart.
	let releases = $state.raw<CatalogueRelease[] | null>(null);
	let ready = $state.raw<TrackRequest[] | null>(null);
	// Requests are unread by time; releases by id, because the feed has no usable release time.
	let seenAt = $state<number | null>(null);
	let seenReleases = $state.raw<string[] | null>(null);
	// What the member had already seen when they opened the panel, so its new items can say so.
	let since = $state<{ at: number | null; releases: string[] | null } | null>(null);
	let loaded = $state(false);
	let open = false;
	const id = $props.id();
	let abort: AbortController | undefined;
	const account = observeAccountSession(() => { abort?.abort(); releases = ready = seenAt = seenReleases = since = null; loaded = false; });

	const requestTime = (row: TrackRequest) => (row.resolved_at ?? 0) * 1000;
	const unread = $derived(unreadReleases((releases ?? []).map((row) => row.mbid), seenReleases) + unreadCount((ready ?? []).map(requestTime), seenAt));
	const freshRelease = (release: CatalogueRelease) => since?.releases != null && !since.releases.includes(release.mbid);
	const freshRequest = (row: TrackRequest) => since?.at != null && requestTime(row) > since.at;
	const following = $derived(saved.list('artist').length > 0);

	// The requests API answers 404 while the feature is off: nothing to show, not a failure.
	async function readReady(api: ApiClient, owner: AccountSession, signal: AbortSignal) {
		try {
			const binding = await api.readSessionBinding(signal);
			const summary = await new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner, binding } }).readTrackRequests(signal);
			if (summary.binding !== binding) return null;
			return summary.requests.filter((row) => row.status === 'fulfilled').sort((a, b) => requestTime(b) - requestTime(a)).slice(0, 5);
		} catch (cause) {
			return cause instanceof ApiError && cause.status === 404 ? [] : null;
		}
	}

	// The quiet check behind the unread dot reads only the release feed; opening the panel reads the requests too.
	async function refresh(withRequests: boolean) {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		try {
			await read(withRequests, signal);
		} finally {
			if (!signal.aborted && withRequests) loaded = true;
		}
	}

	async function read(withRequests: boolean, signal: AbortSignal) {
		await ensureLibraryScope();
		const owner = await account.capture();
		if (!owner || signal.aborted) return;
		const api = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
		// The feed takes at most 50 artists: the most recently followed (the saved list is newest first).
		const artists = saved.list('artist').slice(0, 50).map((row) => row.id);
		const [feed, requests] = await Promise.all([
			artists.length
				? Promise.all([readNewReleases(api, { artists, limit: 8 }, signal), catalogueVisibility.playableOnly()]).then(([page, playableOnly]) => (playableOnly ? page.items.filter((row) => row.available) : page.items), () => null)
				: [],
			withRequests ? readReady(api, owner, signal) : ready
		]);
		if (signal.aborted || !owner.isCurrent()) return;
		releases = feed;
		ready = requests;
		const session = browserStorage('session');
		seenAt ??= loadSeenAt(session);
		seenReleases ??= loadSeenReleases(session);
		// A device that has never opened the panel starts from what is there now, so the first visit shows no backlog as new.
		if (seenAt === null) saveSeenAt(session, (seenAt = Date.now()));
		if (seenReleases === null && releases) saveSeenReleases(session, (seenReleases = rememberReleases(null, releases.map((row) => row.mbid))));
		if (open) markSeen();
	}

	// Everything on screen counts as seen, including what a refresh brings in while the panel stays open.
	function markSeen() {
		const session = browserStorage('session');
		saveSeenAt(session, (seenAt = Date.now()));
		if (releases) saveSeenReleases(session, (seenReleases = rememberReleases(seenReleases, releases.map((row) => row.mbid))));
	}

	async function toggled(event: ToggleEvent) {
		open = event.newState === 'open';
		if (!open) return;
		// An open before the first refresh finishes must still start from the stored marks, not overwrite them.
		await ensureLibraryScope();
		if (!open) return;
		const session = browserStorage('session');
		seenAt ??= loadSeenAt(session);
		seenReleases ??= loadSeenReleases(session);
		since = { at: seenAt, releases: seenReleases };
		markSeen();
		void refresh(true);
	}

	// Members who follow no artist have nothing to check quietly: the panel reads on first open, so a page
	// that never shows it makes no request. Following artists is the only thing the unread dot waits on.
	$effect(() => {
		void catalogueVisibility.version;
		if (following) untrack(() => void refresh(false).catch(() => {}));
	});
	onDestroy(() => { abort?.abort(); account.dispose(); });
</script>

<button type="button" class="bell" popovertarget={id} aria-label={unread ? `What’s new, ${unread} unread` : 'What’s new'}>
	<!-- Drawn here, not in the shared icon set, so the bell stays out of the first-load bundle. -->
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
						<a href={requestLibraryHref(row) ?? '/requests'}>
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
