<script lang="ts" generics="T">
	import type { Snippet } from 'svelte';
	import EmptyState from '../ui/EmptyState.svelte';
	import { page } from '$app/state';
	import { signInHref } from '../return-path.js';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import type { ChartView } from './chart-view.svelte.js';

	let { view, retry, ready, inline = false }: {
		view: ChartView<T>; retry: () => void; ready: Snippet<[T[]]>;
		inline?: boolean;
	} = $props();
</script>

{#if view.kind === 'ready' && view.items.length}
	{@render ready(view.items)}
{:else if view.kind === 'ready'}
	{#if inline}
		<p class="inline">Charts fill up as more members listen. <a href="/search">Find songs</a></p>
	{:else}
		<EmptyState icon="list-music" title="Charts fill up as more members listen" hint="Nothing has charted yet. Check back soon." action={{ label: 'Find songs', href: '/search' }} />
	{/if}
{:else if view.kind === 'loading'}
	<p class="status" role="status">Loading chart…</p>
{:else if view.kind === 'signin'}
	<p class="status">Charts are for members. <a href={signInHref(page.url)}>Sign in</a> and we will bring you back.</p>
{:else if view.kind === 'error'}
	<div class="error" role="alert">
		<p>This chart didn’t load.{#if view.reference} <ErrorReference reference={view.reference} />{/if}</p>
		<button type="button" onclick={retry}>Try again</button>
	</div>
{/if}

<style>
	.inline, .status, .error { max-inline-size: 100%; }
	.inline, .status { margin: 0; color: var(--nt-fg-muted); }
	.inline a, .status a { color: var(--nt-fg); }
</style>
