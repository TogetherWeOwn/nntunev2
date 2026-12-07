<script lang="ts">
	import type { Snippet } from 'svelte';
	import Icon from '../design/Icon.svelte';
	import type { PlaybackStatus } from './mediaController.js';

	let { playbackStatus, playCurrent, pauseCurrent, retryCurrent, compact = false, large = false, previous, next, hasNext, before, after }: {
		playbackStatus: PlaybackStatus;
		playCurrent: () => Promise<void>;
		pauseCurrent: () => void;
		retryCurrent: () => Promise<void>;
		compact?: boolean;
		large?: boolean;
		previous: () => void;
		next: () => void;
		hasNext: boolean;
		before?: Snippet;
		after?: Snippet;
	} = $props();
	const canPause = $derived(playbackStatus === 'playing' || playbackStatus === 'starting');
	const playLabel = $derived(playbackStatus === 'error' || playbackStatus === 'retrying' ? 'Retry playback' : canPause ? 'Pause' : 'Play');
</script>

<div class="nt-player-transport" class:compact class:large role="group" aria-label="Playback controls">
	{@render before?.()}
	{#if compact}
		<button class="nt-player-icon" type="button" aria-label="Previous track" title="Previous track"
			onclick={previous}><Icon name="skip-back" size={18} /></button>
	{/if}
	<button class="nt-button play-pause" class:nt-player-icon={compact} type="button"
		data-testid="player-play-pause" title={playLabel}
		disabled={playbackStatus === 'unavailable'}
		aria-disabled={playbackStatus === 'retrying' ? 'true' : undefined}
		onclick={() => {
			if (playbackStatus === 'retrying') return;
			if (playbackStatus === 'error') void retryCurrent();
			else if (canPause) pauseCurrent();
			else void playCurrent();
		}}>
		{#if compact}<Icon name={canPause ? 'pause' : playbackStatus === 'error' ? 'refresh-cw' : 'play'} size={18} />{/if}
		<span class:nt-visually-hidden={compact}>{playLabel}</span>
	</button>
	{#if compact}
		<button class="nt-player-icon" type="button" aria-label="Next track" title="Next track"
			disabled={!hasNext}
			onclick={next}><Icon name="skip-forward" size={18} /></button>
	{/if}
	{@render after?.()}
</div>

<style>
	.nt-player-transport {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: var(--nt-space-2);
	}
	.nt-player-transport.compact { justify-content: center; }
	.play-pause {
		flex: 0 0 auto;
		min-block-size: 2.75rem;
		border: 0;
		cursor: pointer;
		font: inherit;
	}
	.play-pause:is(:disabled, [aria-disabled='true']) { cursor: default; opacity: .5; }
	.compact .play-pause {
		min-block-size: 0;
		border-radius: 50%;
		background: var(--nt-accent);
		color: var(--nt-accent-fg);
	}
	.large { gap: 1rem; --nt-player-icon-size: 2.65rem; }
	.large .play-pause { --nt-player-icon-size: 3.55rem; }
	@media (max-width: 799px) {
		.compact:not(.large) { gap: 0; --nt-player-icon-size: 2.1rem; }
		.compact:not(.large) .play-pause { --nt-player-icon-size: 2.14rem; }
	}
	@media (width <= 40rem) {
		.large { gap: .65rem; }
		.large .play-pause { --nt-player-icon-size: 3rem; }
	}
</style>
