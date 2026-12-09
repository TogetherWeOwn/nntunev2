<script lang="ts">
	import { MARK_PATHS } from '#lib/design/mark.js';

	let { href }: { href: string } = $props();
</script>

<a class="nt-brand" {href}>
	<span class="nt-mark">
		<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2"
			stroke-linecap="round" stroke-linejoin="round" focusable="false" aria-hidden="true">{@html MARK_PATHS}</svg>
	</span><span class="nt-brand-name">NNTune</span>
</a>

<style>
	.nt-brand {
		display: inline-flex;
		align-items: center;
		gap: .65rem;
		margin-inline-end: var(--nt-space-2);
		color: var(--nt-fg);
		font-size: 1.34rem;
		font-weight: 800;
		letter-spacing: -.055em;
		text-decoration: none;
		white-space: nowrap;
		justify-self: start;
	}

	.nt-mark {
		display: grid;
		place-items: center;
		inline-size: 2.06rem;
		aspect-ratio: 1;
		border-radius: .62rem;
		background: var(--nt-accent);
		color: var(--nt-accent-fg);
	}

	@media (max-width: 799px) {
		.nt-brand { font-size: 1.05rem; gap: .35rem; margin: 0; }
		.nt-mark { inline-size: 1.65rem; border-radius: .5rem; }
	}
</style>
