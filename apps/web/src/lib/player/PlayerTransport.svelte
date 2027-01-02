<script lang="ts">
	import { resumeTrack } from '../catalogue/play.js';
	import Icon from '../design/Icon.svelte';
	import { browserStorage } from '../library/cache.js';
	import { listener } from '../listener/index.svelte.js';
	import { getAppPlayer } from './appPlayerContext.js';
	import { shuffleUpcoming } from './queue.js';

	let { compact = false, large = false }: {
		compact?: boolean;
		large?: boolean;
	} = $props();
	const player = getAppPlayer();
	const { queue, media } = player;
	const { repeat } = media;
	const transportId = $props.id();
	const repeatModeId = transportId + '-repeat-mode';
	const playbackStatus = $derived(player.transportStatus);
	const hasNext = $derived($queue.currentIndex < $queue.tracks.length - 1);
	const canPause = $derived(playbackStatus === 'playing' || playbackStatus === 'starting');
	const playLabel = $derived(playbackStatus === 'error' || playbackStatus === 'retrying' ? 'Retry playback' : canPause ? 'Pause' : 'Play');
</script>

<div class="nt-player-transport" class:compact class:large role="group" aria-label="Playback controls">
	{#if compact}
		<button class="nt-player-icon mode" type="button" aria-label={large ? 'Shuffle upcoming' : 'Shuffle queue'} title="Shuffle upcoming"
			disabled={$queue.tracks.length - $queue.currentIndex < 3}
			onclick={() => player.replaceQueue(shuffleUpcoming(queue.snapshot))}><Icon name="shuffle" size={18} /></button>
		<button class="nt-player-icon" type="button" aria-label="Previous track" title="Previous track"
			onclick={media.previousFromTransport}><Icon name="skip-back" size={18} /></button>
	{/if}
	<button class="nt-button play-pause" class:nt-player-icon={compact} type="button"
		data-testid="player-play-pause" title={playLabel}
		disabled={playbackStatus === 'unavailable'}
		aria-disabled={playbackStatus === 'retrying' ? 'true' : undefined}
		onclick={() => {
			if (playbackStatus === 'retrying') return;
			if (playbackStatus === 'error') void media.retryCurrent();
			else if (canPause) media.pauseCurrent();
			else void resumeTrack(player, player.sessionOwner ?? listener.current?.session);
		}}>
		{#if compact}<Icon name={canPause ? 'pause' : playbackStatus === 'error' ? 'refresh-cw' : 'play'} size={18} />{/if}
		<span class:nt-visually-hidden={compact}>{playLabel}</span>
	</button>
	{#if compact}
		<button class="nt-player-icon" type="button" aria-label="Next track" title="Next track"
			disabled={!hasNext}
			onclick={() => media.nextFromQueue('system')}><Icon name="skip-forward" size={18} /></button>
		<button class="nt-player-icon mode" type="button" aria-label={large ? 'Repeat' : 'Repeat playback'} title={$repeat === 'one' ? 'Repeat track' : 'Repeat queue'}
			aria-pressed={$repeat !== 'off'}
			aria-describedby={$repeat === 'off' ? undefined : repeatModeId}
			onclick={() => media.setRepeat($repeat === 'off' ? 'queue' : $repeat === 'queue' ? 'one' : 'off', browserStorage('local'))}>
			<Icon name={$repeat === 'one' ? 'repeat-1' : 'repeat'} size={18} />
		</button>
		<span id={repeatModeId} hidden>{$repeat === 'one' ? 'Current track' : 'Entire queue'}</span>
	{/if}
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
		--nt-player-icon-size: 2.35rem;
	}
	.mode[aria-pressed='true'] { color: var(--nt-accent); }
	.large { gap: 1rem; --nt-player-icon-size: 2.65rem; }
	.large .play-pause { --nt-player-icon-size: 3.55rem; }
	@media (max-width: 799px) {
		.compact:not(.large) { gap: 0; --nt-player-icon-size: 2.1rem; }
		.compact:not(.large) .play-pause { --nt-player-icon-size: 2.14rem; }
		.compact:not(.large) .mode { display: none; }
	}
	@media (width <= 40rem) {
		.large { gap: .65rem; }
		.large .play-pause { --nt-player-icon-size: 3rem; }
	}
</style>
