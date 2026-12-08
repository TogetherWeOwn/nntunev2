<script lang="ts">
	/**
	 * An empty list: an icon, a bold one-line title, one muted sentence and one pill button or link.
	 *
	 * icon     an `Icon` name
	 * title    "Songs you like will appear here"
	 * hint     "Save songs by tapping the heart."
	 * action   { label, href } renders a link; { label, onclick } renders a button
	 */
	import Icon from '../design/Icon.svelte';
	import type { IconName } from '../design/icons.js';

	let { icon, title, hint, action }: {
		icon: IconName; title: string; hint: string;
		action?: { label: string; href: string } | { label: string; onclick: () => void };
	} = $props();
</script>

<section class="empty" aria-label={title}>
	<Icon name={icon} size={48} />
	<h2>{title}</h2>
	<p>{hint}</p>
	{#if action && 'href' in action}<a class="pill" href={action.href}>{action.label}</a>
	{:else if action}<button type="button" class="pill" onclick={action.onclick}>{action.label}</button>{/if}
</section>

<style>
	.empty { display: grid; justify-items: center; gap: var(--nt-space-px-8); padding: var(--nt-space-px-64) var(--nt-space-px-16); color: var(--nt-fg-muted); text-align: center; }
	.empty h2 { margin: var(--nt-space-px-8) 0 0; color: var(--nt-fg); font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-display); letter-spacing: -0.03em; }
	.empty p { margin: 0; font-size: var(--nt-text-base); }
	.empty .pill { display: inline-grid; align-items: center; min-block-size: var(--nt-control); margin-block-start: var(--nt-space-px-16); padding: 0 var(--nt-space-px-24); border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-fg); color: var(--nt-bg); font: inherit; font-weight: var(--nt-weight-strong); text-decoration: none; cursor: pointer; }
	.empty .pill:hover { transform: scale(1.04); }
	@media (prefers-reduced-motion: reduce) { .empty .pill:hover { transform: none; } }
</style>
