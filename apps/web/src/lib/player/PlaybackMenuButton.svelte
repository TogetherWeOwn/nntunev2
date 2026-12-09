<script lang="ts">
	import Icon from '../design/Icon.svelte';
	import { getAppPlayer } from './appPlayerContext.js';

	const { sleepTimer } = getAppPlayer().media;
	const clock = $derived(/^\d+:\d{2}/.test($sleepTimer.remaining) ? $sleepTimer.remaining : '');
</script>

<button class="nt-player-icon trigger" type="button" id="nt-player-options" popovertarget="nt-playback-options"
	aria-label="Playback options" title="Playback options" aria-describedby={$sleepTimer.armed ? 'nt-player-options-sleep' : undefined}>
	<Icon name="sliders-vertical" size={18} />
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
