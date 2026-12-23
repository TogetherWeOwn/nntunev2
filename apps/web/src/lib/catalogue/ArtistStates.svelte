<script lang="ts">
	import ErrorReference from '../shell/ErrorReference.svelte';
	import type { ArtistView } from './artist-view.svelte.js';

	let { view, onretry }: { view: Exclude<ArtistView, { kind: 'ready' }>; onretry: () => void } = $props();
</script>

{#if view.kind === 'loading'}
	<div class="skeleton hero" role="status"><span class="nt-visually-hidden">Loading artist…</span></div>
	<div class="rows" aria-hidden="true">
		<div class="skeleton bar"></div>
		{#each { length: 5 } as _}<div class="skeleton row"></div>{/each}
	</div>
{:else}
	<div class="state">
		{#if view.kind === 'error'}
			<h1>Couldn’t load this artist</h1>
			<p role="alert">Something went wrong.{#if view.reference} <ErrorReference reference={view.reference} />{/if}</p>
			<button type="button" onclick={onretry}>Try again</button>
		{:else if view.kind === 'paused'}
			<h1>{view.paywall.headline}</h1>
			<p>{view.paywall.detail}</p>
			{#if view.paywall.ctaHref}<p><a href={view.paywall.ctaHref}>{view.paywall.ctaLabel ?? 'See plans'}</a></p>{/if}
		{:else if view.kind === 'private'}
			<h1>You can’t open this artist right now</h1>
			<p>The catalogue is private right now, and this account doesn’t have access to it. You’re still signed in.</p>
			<p>If you think you should have access, email <a href="mailto:support@nntune.com">support@nntune.com</a>, then try again.</p>
			<button type="button" onclick={onretry}>Try again</button>
		{:else if view.kind === 'signed-out'}
			<h1>Sign in to see this artist</h1>
			<p><a href="/login">Sign in</a></p>
		{:else}
			<h1>Artist not found</h1>
			<p>This artist isn’t in the catalogue. <a href="/search">Search for another</a></p>
		{/if}
	</div>
{/if}

<style>
	.state { display: grid; justify-items: start; gap: var(--nt-space-px-16); padding-block-start: var(--nt-space-px-48); }
	h1 { margin: 0; font-size: var(--nt-text-3xl); font-weight: var(--nt-weight-display); letter-spacing: -0.04em; line-height: var(--nt-leading-display); }
	p { margin: 0; color: var(--nt-fg-muted); }
	button { min-block-size: var(--nt-control-sm); padding: 0 var(--nt-space-px-16); border: 1px solid var(--nt-fg-muted); border-radius: var(--nt-radius-pill); background: transparent; color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); cursor: pointer; }
	button:hover { border-color: var(--nt-fg); }
	.rows { display: grid; gap: var(--nt-space-px-8); }
	.skeleton { background: var(--nt-surface-tint); animation: pulse 1.4s ease-in-out infinite alternate; }
	.hero { block-size: 14.5rem; border-radius: var(--nt-radius-pane); animation: none; }
	.bar { inline-size: 3.5rem; block-size: 3.5rem; border-radius: 50%; }
	.row { block-size: 3rem; border-radius: var(--nt-radius-md); }
	@keyframes pulse { from { opacity: 0.5; } to { opacity: 1; } }
	@media (pointer: coarse) { button { min-block-size: var(--nt-target-coarse); } }
	@media (prefers-reduced-motion: reduce) { .skeleton { animation: none; } }
</style>
