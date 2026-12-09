<script module lang="ts">
	import type { ResolvedLyrics } from '#lib/server/lyrics.js';

	export type TrackLyrics = Readonly<{ trackId: string; result: ResolvedLyrics }>;
</script>

<script lang="ts">
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError } from '#lib/api/client.js';
	import { observeAccountSession } from '#lib/auth-fence.js';
	import Icon from '#lib/design/Icon.svelte';
	import { activeLyricIndex, isLyricsTrackId, parseTrackLyrics, type Lyrics } from './lyrics.js';

	let { trackId, lyrics, positionMs, startOpen = false }: {
		trackId: string; lyrics: TrackLyrics | null; positionMs: number; startOpen?: boolean;
	} = $props();
	const FOLLOW_PAUSE_MS = 5000;
	let disclosure: HTMLDetailsElement | undefined = $state();
	let open = $state(false);
	let remote = $state.raw<Lyrics | null>(null);
	let status = $state('');
	let followPausedUntil = 0;
	let active: AbortController | undefined;
	const local = $derived(lyrics?.trackId === trackId ? lyrics.result : null);
	const lines = $derived(remote?.lines ?? local?.cues.map(({ atMs, text }) => ({ tMs: atMs, text })) ?? []);
	const hasLines = $derived(lines.some(({ text }) => text.trim() !== ''));
	const lyricIndex = $derived(activeLyricIndex(lines, positionMs));
	const supported = $derived(isLyricsTrackId(trackId));
	const session = observeAccountSession(() => {
		active?.abort();
		remote = null;
		status = 'Lyrics are unavailable right now.';
	});

	$effect(() => () => session.dispose());
	$effect(() => {
		const panel = disclosure;
		if (!panel) return;
		const stop = new AbortController();
		const pauseFollow = () => { followPausedUntil = Date.now() + FOLLOW_PAUSE_MS; };
		for (const type of ['wheel', 'pointerdown', 'keydown']) panel.addEventListener(type, pauseFollow, { passive: true, signal: stop.signal });
		return () => stop.abort();
	});
	// scrollIntoView would also scroll the page.
	$effect(() => {
		const panel = disclosure;
		if (!open || !panel || lyricIndex < 0) return;
		const line = panel.querySelector<HTMLElement>('li[aria-current]');
		if (!line || Date.now() < followPausedUntil) return;
		const top = line.offsetTop + line.offsetHeight / 2 - panel.clientHeight / 2;
		const behavior = matchMedia('(prefers-reduced-motion: reduce)').matches ? 'instant' : 'smooth';
		panel.scrollTo({ top: Math.max(0, top), behavior });
	});
	$effect(() => {
		const panel = disclosure;
		if (!open || !panel || local || !supported) return;
		const id = trackId;
		const request = new AbortController();
		session.prepare();
		active = request;
		status = 'Loading lyrics…';
		const current = () => !request.signal.aborted && panel.open && trackId === id;
		let next: ReturnType<typeof setTimeout>;
		let loading = false;

		async function revalidate() {
			if (!current() || document.hidden || loading) return;
			clearTimeout(next);
			loading = true;
			try {
				const owner = await session.capture();
				if (!current()) return;
				if (!owner) throw new Error('Session unavailable');
				const api = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, signal: request.signal, session: { owner } });
				const sent = await owner.run(() => current()
					? { response: api.get<unknown>(`/v1/tracks/${id.toLowerCase()}/lyrics`) }
					: undefined);
				if (!sent) throw new Error('Session unavailable');
				const result = parseTrackLyrics(id, await sent.response);
				const applied = await owner.run(() => {
					if (!current()) return;
					remote = result;
					status = result ? '' : 'Lyrics are unavailable right now.';
					return true;
				});
				if (!applied) throw new Error('Session unavailable');
			} catch (error) {
				if (!current()) return;
				remote = null;
				status = error instanceof ApiError && error.status === 404
					? 'No lyrics available.' : 'Lyrics are unavailable right now.';
			} finally {
				loading = false;
				if (current()) next = setTimeout(revalidate, 90_000);
			}
		}

		document.addEventListener('visibilitychange', () => {
			if (!document.hidden) {
				remote = null;
				status = 'Loading lyrics…';
				void revalidate();
			}
		}, { signal: request.signal });
		void revalidate();
		return () => {
			request.abort();
			clearTimeout(next);
			active = undefined;
			remote = null;
			status = '';
		};
	});
</script>

{#if supported || hasLines}
	<details bind:this={disclosure} open={startOpen} class="lyrics" ontoggle={(event) => { open = event.currentTarget.open; }}>
		<summary><Icon name="list-music" size={17} /> Lyrics</summary>
		{#if remote?.instrumental}
			<p>Instrumental</p>
		{:else if hasLines}
			<ol role="list">
				{#each lines as { text }, index}
					{#if text.trim()}
						<li aria-current={index === lyricIndex ? 'true' : undefined}>{text}</li>
					{/if}
				{/each}
			</ol>
		{:else if remote?.plain}
			<p class="plain">{remote.plain}</p>
		{:else if status}
			<p role="status">{status}</p>
		{/if}
	</details>
{/if}

<style>
	details {
		position: relative;
		max-inline-size: 65ch;
		margin-block-start: var(--nt-space-3);
		border-radius: var(--nt-radius-pane);
		background: color-mix(in srgb, var(--hero, var(--nt-accent)) 40%, var(--nt-shell-pane));
		font-size: var(--nt-text-sm);
	}
	details[open] {
		overflow-y: auto;
	}
	summary {
		min-block-size: 3rem;
		align-content: center;
		padding-inline: .65rem;
		font-weight: var(--nt-weight-strong);
		cursor: pointer;
	}
	summary :global(svg) { margin-inline: .2rem; vertical-align: middle; }
	details[open] > summary {
		position: sticky;
		inset-block-start: 0;
		z-index: 1;
		background: color-mix(in srgb, var(--hero, var(--nt-accent)) 40%, var(--nt-shell-pane));
	}
	ol {
		list-style: none;
		padding: .55rem 1rem 1.5rem;
		margin: 0;
	}
	p { margin: 0; padding: .55rem 1rem; }
	li, .plain {
		white-space: pre-wrap;
		overflow-wrap: anywhere;
		color: var(--nt-fg-muted);
		font-size: clamp(1.25rem, 1rem + 0.8vw, 1.5rem);
		font-weight: var(--nt-weight-display);
		line-height: 1.25;
	}
	li[aria-current] {
		color: var(--nt-fg);
	}
	li + li {
		margin-block-start: var(--nt-space-3);
	}
</style>
