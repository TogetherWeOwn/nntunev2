<script lang="ts">
	import { getAppPlayer } from './appPlayerContext.js';

	const { sleepTimer } = getAppPlayer().media;
	const clock = $derived(/^\d+:\d{2}/.test($sleepTimer.remaining) ? $sleepTimer.remaining : '');
</script>

<button class="nt-player-icon trigger" type="button" id="nt-player-options" popovertarget="nt-playback-options"
	aria-label="Playback options" title="Playback options" aria-describedby={$sleepTimer.armed ? 'nt-player-options-sleep' : undefined}>
	<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" focusable="false" aria-hidden="true"><path d="M6 4v16M12 4v16M18 4v16"/><circle cx="6" cy="14" r="2.2"/><circle cx="12" cy="8" r="2.2"/><circle cx="18" cy="15" r="2.2"/></svg>
	{#if $sleepTimer.armed}
		<span class="badge" class:dot={!clock} aria-hidden="true">{clock}</span>
		<span id="nt-player-options-sleep" class="nt-visually-hidden">Sleep timer on: {$sleepTimer.remaining}</span>
	{/if}
</button>

<style>
	.trigger { position: relative; }
	.badge {
		position: absolute;
		inset: auto 0 0 auto;
		padding: 0 var(--nt-space-px-4);
		border-radius: var(--nt-radius-pill);
		background: var(--nt-accent);
		color: var(--nt-accent-fg);
		font: var(--nt-weight-strong) var(--nt-text-2xs) / 1.25 var(--nt-font);
		font-variant-numeric: tabular-nums;
	}
	.badge.dot { inline-size: .5rem; block-size: .5rem; padding: 0; inset: .2rem .2rem auto auto; }
</style>
