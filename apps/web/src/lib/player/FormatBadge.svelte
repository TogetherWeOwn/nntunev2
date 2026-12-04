<script module lang="ts">
	export function sourceIsFlac(source: string | null | undefined): boolean {
		return source?.split(/[?#]/, 1)[0].toLowerCase().endsWith('.flac') ?? false;
	}
</script>

<script lang="ts">
	import Icon from '../design/Icon.svelte';
	let { label = 'FLAC', micro = false }: { label?: string; micro?: boolean } = $props();
</script>

<span class="format" class:micro title="Lossless FLAC">
	{#if !micro}<Icon name="disc-3" size={12} />{/if}{label}
</span>

<style>
	.format {
		display: inline-flex; align-items: center; gap: .26rem; padding: .18rem .34rem;
		border: 1px solid color-mix(in srgb, var(--nt-accent) 31%, var(--nt-border)); border-radius: .28rem;
		background: var(--nt-accent-tint); color: var(--nt-accent); font-size: .62rem; font-weight: 800;
		letter-spacing: .045em; line-height: normal; white-space: nowrap;
	}
	.micro { padding: .06rem .18rem; font-size: .46rem; border-radius: .18rem; }
</style>
