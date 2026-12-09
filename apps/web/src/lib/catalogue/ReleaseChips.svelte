<script lang="ts">
	import type { releaseFilters } from './artist-view.svelte.js';

	let { tabs, current, onpick }: {
		tabs: typeof releaseFilters; current: (typeof releaseFilters)[number]; onpick: (id: string) => void;
	} = $props();
</script>

{#if tabs.length > 1}
	<div class="tabs" role="group" aria-label="Filter releases">
		{#each tabs as filter (filter.id)}
			<button type="button" aria-pressed={filter === current} onclick={() => onpick(filter.id)}>{filter.label}</button>
		{/each}
	</div>
{/if}

<style>
	.tabs { display: flex; gap: var(--nt-space-px-8); margin-block-end: var(--nt-space-px-8); overflow-x: auto; scrollbar-width: none; }
	button { flex: none; min-block-size: var(--nt-control-sm); padding: 0 var(--nt-space-px-16); border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint); color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); cursor: pointer; }
	button:hover { background: var(--nt-surface-tint-hover); }
	button[aria-pressed='true'] { background: var(--nt-fg); color: var(--nt-bg); }
	@media (pointer: coarse) { button { min-block-size: var(--nt-target-coarse); } }
</style>
