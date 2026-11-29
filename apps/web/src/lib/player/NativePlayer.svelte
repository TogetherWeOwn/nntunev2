<script lang="ts">
	import type { ComponentProps, Snippet } from 'svelte';
	import { displayArtist, displayTitle } from '../library/order.js';
	import NativeAudio from './NativeAudio.svelte';
	import PlayerSeek from './PlayerSeek.svelte';
	import type { PlaybackStatus } from './mediaController.js';
	import type { Track } from './queue.js';
	import type { JumpDirection } from './relativeJump.js';

	let {
		currentTrack, mediaRevision, streamUrl, attachNativeAudio,
		playbackStatus, playCurrent, pauseCurrent, retryCurrent,
		seekState, seek,
		restartCanSeek, restartStatus, restartStatusVersion, restartCurrentTrack,
		favoriteAction,
		jumpStatus, jumpStatusVersion, jumpRelative, volumeControls
	}: ComponentProps<typeof NativeAudio> & {
		volumeControls: Snippet<['controls' | 'status']>;
		currentTrack: Track | null;
		seekState: ComponentProps<typeof PlayerSeek>['state'];
		seek: ComponentProps<typeof PlayerSeek>['seek'];
		playbackStatus: PlaybackStatus;
		playCurrent: () => Promise<void>;
		pauseCurrent: () => void;
		retryCurrent: () => Promise<void>;
		restartCanSeek: boolean;
		restartStatus: string;
		restartStatusVersion: number;
		restartCurrentTrack: () => void;
		jumpStatus: string;
		jumpStatusVersion: number;
		jumpRelative: (direction: JumpDirection) => void;
		favoriteAction?: Snippet<[statusOnly: boolean]>;
	} = $props();
	const canPause = $derived(playbackStatus === 'playing' || playbackStatus === 'starting');
	const playLabel = $derived(playbackStatus === 'error' || playbackStatus === 'retrying' ? 'Retry playback' : canPause ? 'Pause' : 'Play');
	const statusText: Record<PlaybackStatus, string> = {
		unavailable: 'Playback is unavailable.',
		paused: 'Paused',
		starting: 'Starting playback…',
		playing: 'Playing',
		blocked: 'Playback was blocked. Press Play to try again.',
		error: 'This audio could not be loaded or played. Retry playback or choose another track.',
		retrying: 'Retrying playback…'
	};
</script>

<section aria-label="Player">
	<h2>Now playing</h2>
	<div class="nt-player-row">
		{#if currentTrack}
			<p class="nt-player-identity" data-testid="library-now-playing">
				{displayTitle(currentTrack)}{#if displayArtist(currentTrack)}{' — '}{displayArtist(currentTrack)}{/if}
			</p>
		{/if}
		<div class="nt-player-primary">
			<div class="nt-library-player-controls" role="group" aria-label="Playback controls">
				<button class="nt-button nt-library-transport" type="button"
					data-testid="player-play-pause" title={playLabel}
					disabled={playbackStatus === 'unavailable'}
					aria-disabled={playbackStatus === 'retrying' ? 'true' : undefined}
					onclick={() => {
						if (playbackStatus === 'retrying') return;
						if (playbackStatus === 'error') void retryCurrent();
						else if (canPause) pauseCurrent();
						else void playCurrent();
					}}>
					{playLabel}
				</button>
			</div>
			{#key seekState.attachment}<PlayerSeek state={seekState} {seek} />{/key}
		</div>
	</div>
	<div class="nt-player-extras">
		{#if streamUrl}<NativeAudio {mediaRevision} {streamUrl} {attachNativeAudio} />{/if}
		<button class="nt-button nt-button--ghost nt-library-restart" type="button"
			data-testid="library-restart" disabled={!restartCanSeek}
			aria-describedby={restartCanSeek ? undefined : 'library-restart-hint'} onclick={restartCurrentTrack}>
			Restart current track
		</button>
		{@render favoriteAction?.(false)}
		{@render favoriteAction?.(true)}
	</div>
	{#key seekState.attachment}
		<p class="nt-seek-feedback" aria-live="polite" aria-atomic="true">
			{#if seekState.seeking}<span aria-hidden="true">Seeking… </span>{/if}
			{#key seekState.feedbackVersion}{#if seekState.feedback}<span>{seekState.feedback}</span>{/if}{/key}
		</p>
	{/key}
	{@render volumeControls('controls')}
	{@render statusLines()}
	{@render jumpExtension()}
</section>

{#snippet statusLines()}
	<div class="nt-player-status">
		{@render volumeControls('status')}
		<p role="status" aria-atomic="true">{statusText[playbackStatus]}</p>
		{#if !restartCanSeek}
			<p id="library-restart-hint">Restart is unavailable until this track can seek.</p>
		{/if}
		<p data-testid="library-restart-status" aria-live="polite">{#key restartStatusVersion}{restartStatus}{/key}</p>
	</div>
{/snippet}

{#snippet jumpExtension()}
	<div class="nt-player-jump">
		<button
			class="nt-button nt-button--ghost"
			type="button"
			data-testid="player-seek-back"
			onclick={() => jumpRelative('back')}
		>
			Back 10 seconds
		</button>
		<button
			class="nt-button nt-button--ghost"
			type="button"
			data-testid="player-seek-forward"
			onclick={() => jumpRelative('forward')}
		>
			Forward 10 seconds
		</button>
	</div>
	<p data-testid="player-seek-feedback" aria-live="polite">{#key jumpStatusVersion}{jumpStatus}{/key}</p>
{/snippet}

<style>
	.nt-player-identity {
		overflow-wrap: anywhere;
	}
	.nt-library-player-controls {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: var(--nt-space-2) var(--nt-space-3);
	}
	.nt-library-transport,
	.nt-library-restart {
		flex: 0 0 auto;
		min-height: 2.75rem;
		border: 0;
		cursor: pointer;
		font: inherit;
	}
	.nt-library-transport:disabled,
	.nt-library-transport[aria-disabled='true'],
	.nt-library-restart:disabled {
		cursor: default;
		opacity: 0.5;
	}
	.nt-player-jump {
		display: flex;
		flex-wrap: wrap;
		gap: var(--nt-space-2) var(--nt-space-3);
		margin-block: var(--nt-space-2);
	}
	.nt-player-jump button {
		min-height: 2.75rem;
	}

	.nt-player-row { display: contents; }
	.nt-player-primary { display: grid; min-inline-size: 0; }
	.nt-player-extras { display: flex; align-items: center; gap: var(--nt-space-2); }
	.nt-player-extras { flex-wrap: wrap; margin-block: var(--nt-space-2); }
	.nt-seek-feedback:empty { margin: 0; }
</style>
