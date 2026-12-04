<script module lang="ts">
	import type { ResolvedLyrics } from '#lib/server/lyrics.js';

	export type TrackLyrics = Readonly<{ trackId: string; result: ResolvedLyrics }>;
</script>

<script lang="ts">
	import { ApiClient, ApiError } from '#lib/api/client.js';
	import { observeAccountSession } from '#lib/auth-fence.js';
	import { activeAttributions } from '#lib/attributions/index.js';
	import { normalizeLyrics, activeLyricIndex, isLyricsTrackId, type Lyrics } from './lyrics.js';

	let { trackId, lyrics, positionMs }: { trackId: string; lyrics: TrackLyrics | null; positionMs: number } = $props();
	let result = $state.raw<Lyrics | null>(null);
	let status = $state('');
	let request: AbortController | undefined;
	const local = $derived(lyrics?.trackId === trackId ? lyrics.result : null);
	const localLines = $derived(local?.cues ?? []);
	const lines = $derived(result?.lines ?? localLines);
	const current = $derived(activeLyricIndex(lines, positionMs));
	const credit = activeAttributions.find(({ id }) => id === 'lrclib');
	const supported = $derived(isLyricsTrackId(trackId));
	const session = observeAccountSession(() => {
		request?.abort();
		result = null;
		status = '';
	});
	$effect(() => () => { request?.abort(); session.dispose(); });

	async function load(id: string) {
		session.prepare();
		request?.abort();
		const attempt = new AbortController();
		request = attempt;
		result = null;
		status = 'Loading lyrics…';
		try {
			const owner = await session.capture();
			if (attempt.signal.aborted) return;
			if (!owner) throw new Error('Session unavailable');
			const api = new ApiClient({ baseUrl: '', signal: attempt.signal, session: { owner } });
			const response = await api.get<unknown>(`/v1/tracks/${id.toLowerCase()}/lyrics`);
			if (attempt.signal.aborted || id !== trackId || !owner.isCurrent()) return;
			await owner.run(() => {
				if (attempt.signal.aborted || id !== trackId) return;
				result = normalizeLyrics(id, response);
				status = result ? '' : 'Lyrics are unavailable right now.';
			});
		} catch (error) {
			if (attempt.signal.aborted || id !== trackId) return;
			status = error instanceof ApiError && error.status === 404
				? 'No lyrics available.' : 'Lyrics are unavailable right now.';
		}
	}

	function toggle(event: Event & { currentTarget: HTMLDetailsElement }) {
		if (!event.currentTarget.open) {
			request?.abort();
			result = null;
			status = '';
		} else if (supported) {
			void load(trackId);
		}
	}
</script>

{#if supported || localLines.some(({ text }) => text.trim() !== '')}
	<details ontoggle={toggle}>
		<summary>Lyrics</summary>
		{#if result?.instrumental}
			<p>Instrumental</p>
		{:else if lines.some(({ text }) => text.trim() !== '')}
			<ol role="list">
				{#each lines as { text }, index}
					{#if text.trim() !== ''}
						<li aria-current={index === current ? 'true' : undefined} class:current={index === current}>{text}</li>
					{/if}
				{/each}
			</ol>
		{:else if result?.plain}
			<p class="plain">{result.plain}</p>
		{:else}
			<p role="status">{status}</p>
		{/if}
		{#if credit && (result || local?.source === 'lrclib')}
			<a class="credit" href={credit.sourceUrl}>Lyrics: {credit.name}</a>
		{/if}
	</details>
{/if}

<style>
	details {
		max-inline-size: 65ch;
		margin-block-start: var(--nt-space-3);
	}
	summary {
		min-block-size: 3rem;
		align-content: center;
		cursor: pointer;
	}
	ol {
		list-style: none;
		padding: 0;
		margin: 0;
	}
	li, .plain {
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}
	li + li {
		margin-block-start: var(--nt-space-2);
	}
	.current {
		font-weight: 700;
		text-decoration: underline;
	}
	.credit {
		display: inline-flex;
		align-items: center;
		min-block-size: 2rem;
		margin-block-start: var(--nt-space-2);
		text-decoration: underline;
	}
</style>
