<script lang="ts">
	import '#lib/design/signed-in.css';
	import { onDestroy, untrack } from 'svelte';
	import { page } from '$app/state';
	import { ApiError } from '#lib/api/client.js';
	import { readAlbum } from '#lib/catalogue/client.js';
	import NewReleaseCard from '#lib/catalogue/NewReleaseCard.svelte';
	import { readNewReleases, type CatalogueRelease, type NewReleasesQuery } from '#lib/catalogue/new-releases.js';
	import { playAll } from '#lib/catalogue/play.js';
	import { deriveOwned, listener, ownerOfItem, type ListenerOwner, type Owned } from '#lib/listener/index.svelte.js';
	import EmptyState from '#lib/ui/EmptyState.svelte';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import { claimPlay } from '#lib/latest.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';

	const chips: { label: string; type?: NonNullable<NewReleasesQuery['type']> }[] = [
		{ label: 'All' }, { label: 'Albums', type: 'album' }, { label: 'Singles', type: 'single' }, { label: 'EPs', type: 'ep' }
	];
	const PAGE = 30;
	const HIDDEN_PAGES = 5;

	const player = getAppPlayer();
	const chip = $derived(chips.find(({ type }) => type === page.url.searchParams.get('type')) ?? chips[0]!);
	const href = (type?: string) => (type ? `/new-releases?type=${type}` : '/new-releases');

	let releases = $state.raw<Owned<CatalogueRelease>[]>([]);
	let cursor = $state<string | null>(null);
	let phase = $state<'loading' | 'more' | 'idle' | 'error' | 'sign-in'>('loading');
	let reference = $state<string>();
	let attempt = $state(0);
	let notice = $state('');
	let abort: AbortController | undefined;
	onDestroy(() => { abort?.abort(); });

	async function load(type: typeof chip.type, after: string | null, signal: AbortSignal) {
		phase = after ? 'more' : 'loading';
		reference = undefined;
		if (!after) { releases = []; cursor = null; }
		let owner: ListenerOwner | undefined;
		try {
			const [acquired, playableOnly] = await Promise.all([listener.acquire(signal), catalogueVisibility.playableOnly()]);
			owner = acquired;
			if (signal.aborted) return;
			if (!owner) return void (phase = 'sign-in');
			let all = after ? releases : [];
			let from = after;
			for (let hidden = 0; ; hidden++) {
				const next = await readNewReleases(owner, { type, cursor: from, limit: PAGE }, signal);
				if (signal.aborted || !owner.ensureCurrent()) return;
				const shown = (playableOnly ? next.items.filter((row) => row.available) : next.items).filter((row) => !all.some((have) => have.mbid === row.mbid));
				all = [...all, ...owner.ownAll(shown)];
				from = next.next_cursor;
				if (shown.length || !from || hidden >= HIDDEN_PAGES) break;
			}
			releases = all;
			cursor = from;
			phase = 'idle';
		} catch (cause) {
			if (signal.aborted) return;
			if (owner && !owner.ensureCurrent()) return;
			phase = cause instanceof ApiError && cause.status === 401 ? 'sign-in' : 'error';
			reference = cause instanceof ApiError ? cause.requestId : undefined;
		}
	}

	$effect(() => {
		const type = chip.type;
		void attempt;
		void listener.revision;
		void catalogueVisibility.version;
		notice = '';
		abort?.abort();
		abort = new AbortController();
		const { signal } = abort;
		untrack(() => void load(type, null, signal));
	});

	function more() {
		abort = new AbortController();
		void load(chip.type, cursor, abort.signal);
	}

	async function play(release: Owned<CatalogueRelease>) {
		const owner = ownerOfItem(release);
		if (!owner || !owner.ensureCurrent()) return;
		notice = '';
		const isLatest = claimPlay();
		const signal = abort?.signal;
		try {
			if (!signal) throw new Error('No session');
			const { tracks } = await readAlbum(owner, release.mbid, signal, true);
			if (!isLatest() || signal.aborted || !owner.isCurrent()) return;
			if (!tracks.length) throw new Error('Nothing to play');
			// Play here does not follow Allow explicit content.
			await playAll(player, tracks.map((track) => deriveOwned(track, { ...track, explicit: track.explicit === true ? true : undefined })), undefined, isLatest);
		} catch {
			if (isLatest() && !signal?.aborted && owner.isCurrent()) notice = `Couldn’t play ${release.title}. Try again.`;
		}
	}
</script>

{#snippet showMore()}
	<button type="button" class="more nt-button" disabled={phase === 'more'} onclick={more}>{phase === 'more' ? 'Loading…' : 'Show more'}</button>
{/snippet}

<svelte:head>
	<title>New releases — NNTune</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page releases" id="main-content" aria-busy={phase === 'loading'}>
	<h1 class="nt-workbench-title">New releases</h1>

	<nav class="chips" aria-label="Release type">
		{#each chips as { label, type } (label)}
			<a href={href(type)} aria-current={type === chip.type ? 'page' : undefined}>{label}</a>
		{/each}
	</nav>

	<p role="status" class="notice" class:nt-visually-hidden={!notice}>{notice}</p>

	{#if phase === 'sign-in'}
		<p>Sign in to see new releases. <a href="/login">Sign in</a></p>
	{:else if phase === 'error' && !releases.length}
		<div role="alert" class="notice">
			<p>New releases aren’t available right now. {#if reference}<ErrorReference {reference} />{/if}</p>
			<button type="button" class="nt-button" onclick={() => attempt++}>Try again</button>
		</div>
	{:else if phase === 'loading'}
		<p role="status" class="notice">Loading new releases…</p>
	{:else if releases.length}
		<div class="grid">
			{#each releases as release (release.mbid)}<NewReleaseCard {release} onplay={play} />{/each}
		</div>
		{#if phase === 'error'}
			<p role="alert" class="notice">Couldn’t load more. {#if reference}<ErrorReference {reference} />{/if}</p>
		{/if}
		{#if cursor}{@render showMore()}{/if}
	{:else if cursor}
		{@render showMore()}
	{:else}
		<EmptyState icon="disc-3" title="No new releases yet" hint={chip.type ? 'Try another type, or check back soon.' : 'Check back soon.'} action={{ label: 'Find music', href: '/search' }} />
	{/if}
</main>

<style>
	.releases { display: grid; gap: var(--nt-space-px-24); align-content: start; }
	.releases > :global(*) { margin-block: 0; }
	.chips { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); }
	.chips a { display: inline-grid; align-items: center; min-block-size: var(--nt-control-sm); padding-inline: var(--nt-space-px-16); border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint); color: var(--nt-fg); font-size: var(--nt-text-sm); text-decoration: none; }
	.chips a:hover { background: var(--nt-surface-tint-hover); }
	.chips a[aria-current] { background: var(--nt-fg); color: var(--nt-bg); }
	.grid { display: grid; grid-template-columns: repeat(auto-fill, 11rem); gap: var(--nt-space-px-8); margin-inline: calc(-1 * var(--nt-space-px-12)); }
	.more { justify-self: start; }
	.notice { color: var(--nt-fg-muted); }
</style>
