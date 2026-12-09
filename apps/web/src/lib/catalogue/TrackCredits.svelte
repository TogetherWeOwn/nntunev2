<script lang="ts">
	/** A song's credits: who performed, wrote and produced it, and the release it comes from. Used in the Credits dialog and on the song page. */
	import { onDestroy, untrack } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError } from '../api/client.js';
	import { observeAccountSession } from '../auth-fence.js';
	import { readReleaseInfo, readTrack, readTrackCredits, type CatalogueTrack, type ReleaseInfo, type TrackCredits } from './client.js';
	import { creditGroups, releaseFacts } from './credit-text.js';

	let { mbid, onloaded }: { mbid: string; onloaded?: (track: CatalogueTrack) => void } = $props();
	type View =
		| { kind: 'loading' | 'signin' | 'error' }
		| { kind: 'ready'; track: CatalogueTrack | null; credits: TrackCredits | null; info: ReleaseInfo | null };
	let view = $state.raw<View>({ kind: 'loading' });
	let abort: AbortController | undefined;
	const account = observeAccountSession(() => { abort?.abort(); view = { kind: 'signin' }; });
	onDestroy(() => { abort?.abort(); account.dispose(); });

	$effect(() => {
		const id = mbid;
		untrack(() => void load(id));
	});

	async function load(id: string) {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		view = { kind: 'loading' };
		try {
			const owner = await account.capture();
			if (!owner) return void (view = { kind: 'error' });
			const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
			const [track, credits] = await Promise.all([readTrack(client, id, signal), readTrackCredits(client, id, signal)]);
			const info = track?.release_mbid ? await readReleaseInfo(client, track.release_mbid, signal) : null;
			if (signal.aborted) return;
			if (track) onloaded?.(track);
			view = { kind: 'ready', track, credits, info };
		} catch (cause) {
			if (signal.aborted) return;
			view = { kind: cause instanceof ApiError && cause.status === 401 ? 'signin' : 'error' };
		}
	}

	const groups = $derived(view.kind === 'ready' ? creditGroups(view.credits) : []);
	const facts = $derived(view.kind === 'ready' ? releaseFacts(view.info) : null);
</script>

<div class="credits" aria-busy={view.kind === 'loading'}>
	{#if view.kind === 'ready'}
		{@const { track } = view}
		{#if track?.artists?.length || track?.artist}
			<section aria-label="Performed by">
				<h3>Performed by</h3>
				<p class="who">
					{#if track.artists?.length}
						{#each track.artists as artist (artist.mbid + artist.join_phrase)}<a href={`/artist/${artist.mbid}`}>{artist.name}</a>{artist.join_phrase}{/each}
					{:else if track.artist_mbid}<a href={`/artist/${track.artist_mbid}`}>{track.artist}</a>
					{:else}{track.artist}{/if}
				</p>
			</section>
		{/if}
		{#each groups as group (group.title)}
			<section aria-label={group.title}>
				<h3>{group.title}</h3>
				<ul>
					{#each group.people as person (person.mbid)}
						<li><a href={`/artist/${person.mbid}`}>{person.name}</a>{#if person.note}<span class="note">{person.note}</span>{/if}</li>
					{/each}
				</ul>
			</section>
		{/each}
		{#if track?.release || facts}
			<section aria-label="Source">
				<h3>Source</h3>
				{#if track?.release}<p class="who">{#if track.release_mbid}<a href={`/album/${track.release_mbid}`}>{track.release}</a>{:else}{track.release}{/if}</p>{/if}
				{#if facts}
					<p class="muted">{[facts.labels.map((l) => l.name).join(', ') || null, facts.date, facts.country].filter(Boolean).join(' · ')}</p>
				{/if}
			</section>
		{/if}
		{#if !groups.length}
			<p class="muted">We don’t have writer, producer or musician credits for this song yet.</p>
		{/if}
	{:else if view.kind === 'loading'}
		<p class="muted" role="status">Loading credits…</p>
	{:else if view.kind === 'signin'}
		<p class="muted">Sign in to see credits.</p>
	{:else}
		<p class="muted" role="alert">Credits didn’t load. Close this and try again.</p>
	{/if}
</div>

<style>
	.credits { display: grid; gap: var(--nt-space-px-16); }
	section { display: grid; gap: var(--nt-space-px-4); }
	h3 { margin: 0; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); color: var(--nt-fg-muted); }
	ul { display: grid; gap: var(--nt-space-px-4); margin: 0; padding: 0; list-style: none; }
	p { margin: 0; }
	.who, li { font-size: var(--nt-text-base); overflow-wrap: anywhere; }
	.muted, .note { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.note::before { content: ' · '; }
	a { color: var(--nt-fg); text-decoration: none; }
	a:hover { text-decoration: underline; }
</style>
