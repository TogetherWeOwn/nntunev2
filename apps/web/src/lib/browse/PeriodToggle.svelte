<script lang="ts">
	import type { ChartPeriod } from '../catalogue/client.js';

	let { period, all = false }: { period: ChartPeriod; /** Adds a link back to the charts landing. */ all?: boolean } = $props();
	const choices = [['day', 'Daily'], ['week', 'Weekly']] as const;
</script>

<nav aria-label="Chart period" data-sveltekit-noscroll>
	{#each choices as [id, label] (id)}
		<a href={`?period=${id}`} aria-current={id === period ? 'page' : undefined}>{label}</a>
	{/each}
	{#if all}<a class="all" href={`/browse/charts?period=${period}`}>All charts</a>{/if}
</nav>

<style>
	nav { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); }
	a { display: inline-grid; align-items: center; min-block-size: var(--nt-control-sm); padding-inline: var(--nt-space-px-16); border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint); color: var(--nt-fg); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); text-decoration: none; }
	a:hover { background: var(--nt-surface-tint-hover); }
	a[aria-current] { background: var(--nt-fg); color: var(--nt-bg); }
	a.all { margin-inline-start: auto; background: none; color: var(--nt-fg-muted); }
	a.all:hover { color: var(--nt-fg); text-decoration: underline; }
	a:focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
</style>
