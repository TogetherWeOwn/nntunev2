<script lang="ts">
	import type { ComponentProps, Snippet } from 'svelte';
	import Icon from '../design/Icon.svelte';
	import Artwork from './Artwork.svelte';
	import { displayArtist, displayTitle } from '../library/order.js';
	import NativeAudio from './NativeAudio.svelte';
	import PlayerSeek from './PlayerSeek.svelte';
	import type { PlaybackStatus } from './mediaController.js';
	import type { QueueState, Track } from './queue.js';
	import type { JumpDirection } from './relativeJump.js';

	let {
		currentTrack, mediaRevision, streamUrl, attachNativeAudio,
		playbackStatus, playCurrent, pauseCurrent, retryCurrent,
		seekState, seek,
		restartCanSeek, restartStatus, restartStatusVersion, restartCurrentTrack,
		favoriteAction, sticky = false, openNowPlaying, queue, previous, next, playQueued,
		jumpStatus, jumpStatusVersion, jumpRelative, volumeControls
	}: ComponentProps<typeof NativeAudio> & {
		volumeControls: Snippet<['controls' | 'status']>;
		currentTrack: Track | null;
		queue: QueueState;
		previous: () => void;
		next: () => void;
		playQueued: (id: string) => void;
		openNowPlaying?: (event: MouseEvent) => void;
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
		sticky?: boolean;
	} = $props();
	let drawer = $state<HTMLDialogElement>();
	let queueOpen = $state(false);
	let queueTrigger = $state<HTMLButtonElement>();
	let volumeOpen = $state(false);
	let volumeFocused = $state(false);
	let volumeTrigger = $state<HTMLButtonElement>();
	const drawerId = $props.id();
	const volumeId = drawerId + '-volume';

	function closeVolume(event: KeyboardEvent): void {
		if (event.key !== 'Escape' || !(volumeOpen || volumeFocused) || !volumeTrigger?.getClientRects().length) return;
		event.preventDefault();
		volumeOpen = false;
		volumeTrigger?.focus();
	}

	function closeQueue(): void {
		queueOpen = false;
		if (queueTrigger?.getClientRects().length) queueTrigger.focus();
	}

	function dismissQueueBackdrop(event: MouseEvent & { currentTarget: HTMLDialogElement }): void {
		const dialog = event.currentTarget;
		if ('closedBy' in HTMLDialogElement.prototype || event.target !== dialog) return;
		const { left, right, top, bottom } = dialog.getBoundingClientRect();
		if (event.clientX < left || event.clientX > right || event.clientY < top || event.clientY > bottom) dialog.close();
	}

	$effect(() => {
		if (!sticky) {
			drawer?.close();
			queueOpen = false;
			volumeOpen = false;
		}
	});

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

<svelte:document onpointerdown={(event) => {
	if (volumeOpen && !volumeTrigger?.parentElement?.contains(event.target as Node)) volumeOpen = false;
}} />
<section aria-label="Player">
	<h2 class:nt-visually-hidden={sticky}>Now playing</h2>
	<div class="nt-player-row" class:sticky data-testid={sticky ? 'player-bar' : undefined}>
		{#if currentTrack}
			{#if sticky}
				<div data-testid="mini-player">
					<a class="nt-player-track" id="nt-player-track" href="/now-playing" onclick={openNowPlaying}>
						<span class="nt-player-art" aria-hidden="true"><Artwork src={currentTrack.artworkUrl} /></span>
						<span class="nt-player-identity" data-testid="library-now-playing">
							<strong>{displayTitle(currentTrack)}</strong>{#if displayArtist(currentTrack)}<span class="nt-visually-hidden">{' — '}</span><small>{displayArtist(currentTrack)}</small>{/if}
						</span>
						<span class="nt-visually-hidden">Now Playing</span>
					</a>
				</div>
			{:else}
				<p class="nt-player-identity" data-testid="library-now-playing">
					{displayTitle(currentTrack)}{#if displayArtist(currentTrack)}{' — '}{displayArtist(currentTrack)}{/if}
				</p>
			{/if}
		{/if}
		<div class="nt-player-primary">
			<div class="nt-library-player-controls" role="group" aria-label="Playback controls">
				{#if sticky}
					<button class="nt-player-icon" type="button" aria-label="Previous track" title="Previous track"
						onclick={previous}><Icon name="skip-back" size={18} /></button>
				{/if}
				<button class="nt-button nt-library-transport" class:nt-player-icon={sticky} type="button"
					data-testid="player-play-pause" title={playLabel}
					disabled={playbackStatus === 'unavailable'}
					aria-disabled={playbackStatus === 'retrying' ? 'true' : undefined}
					onclick={() => {
						if (playbackStatus === 'retrying') return;
						if (playbackStatus === 'error') void retryCurrent();
						else if (canPause) pauseCurrent();
						else void playCurrent();
					}}>
					{#if sticky}<Icon name={canPause ? 'pause' : playbackStatus === 'error' ? 'refresh-cw' : 'play'} size={18} />{/if}
					<span class:nt-visually-hidden={sticky}>{playLabel}</span>
				</button>
				{#if sticky}
					<button class="nt-player-icon" type="button" aria-label="Next track" title="Next track"
						disabled={queue.currentIndex >= queue.tracks.length - 1}
						onclick={next}><Icon name="skip-forward" size={18} /></button>
				{/if}
			</div>
			{#key seekState.attachment}<PlayerSeek state={seekState} {seek} compact={sticky} />{/key}
		</div>
		<div class="nt-player-actions">
			<!-- svelte-ignore a11y_no_noninteractive_element_interactions (Escape dismisses the sound disclosure) -->
			<div role="group" aria-label="Sound" onkeydown={closeVolume}
				onfocusin={(event) => { volumeFocused = event.target !== volumeTrigger; }}
				onfocusout={(event) => {
					if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
						volumeFocused = false;
						volumeOpen = false;
					}
				}}>
				{#if sticky}
					<button class="nt-player-icon nt-volume-trigger" type="button" bind:this={volumeTrigger}
						aria-label="Volume and mute" title="Volume and mute" aria-controls={volumeId}
						aria-expanded={volumeOpen || volumeFocused} onclick={() => { volumeOpen = !volumeOpen; }}>
						<Icon name="volume-2" size={17} />
					</button>
				{/if}
				<div id={volumeId} class="nt-volume" class:volume-open={volumeOpen}>
					{@render volumeControls('controls')}
				</div>
			</div>
			{#if sticky}
				<button class="nt-player-icon" type="button" aria-label="Queue" title="Queue" aria-haspopup="dialog"
					bind:this={queueTrigger} aria-expanded={queueOpen} aria-controls={drawerId}
					onclick={() => { drawer?.showModal(); queueOpen = drawer?.open ?? false; }}>
					<Icon name="list-music" size={18} />
				</button>
				<a class="nt-player-icon nt-player-expand" id="nt-player-expand" href="/now-playing"
					aria-label="Expand to Now Playing" title="Expand to Now Playing" onclick={openNowPlaying}>
					<Icon name="maximize" size={18} />
				</a>
			{/if}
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
	{@render statusLines()}
	{@render jumpExtension()}
</section>

{#if sticky}
	<!-- svelte-ignore a11y_click_events_have_key_events (the dialog closes via Escape and the Close button) -->
	<dialog id={drawerId} class="nt-queue-drawer" aria-label="Playback queue" bind:this={drawer}
		closedby="any" onclick={dismissQueueBackdrop} onclose={closeQueue}>
		<header>
			<h2>Queue</h2>
			<form method="dialog">
				<button class="nt-player-icon" aria-label="Close queue" title="Close queue"><Icon name="x" size={18} /></button>
			</form>
		</header>
		<ol hidden={!queueOpen}>
			{#each queueOpen ? queue.tracks : [] as track, index (track.id)}
				<li>
					<button class="nt-button nt-button--ghost" type="button" aria-current={index === queue.currentIndex ? 'true' : undefined}
						onclick={() => playQueued(track.id)}>
						<strong>{displayTitle(track)}</strong>
						{#if displayArtist(track)}<small>{displayArtist(track)}</small>{/if}
					</button>
				</li>
			{/each}
		</ol>
	</dialog>
{/if}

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
	.nt-player-actions { display: flex; align-items: center; gap: var(--nt-space-1); }
	.nt-player-extras { display: flex; flex-wrap: wrap; align-items: center; gap: var(--nt-space-2); }
	.nt-seek-feedback:empty { margin: 0; }

	.nt-player-row.sticky {
		position: fixed;
		inset: auto 0 var(--nt-tabbar-h);
		z-index: var(--nt-z-player);
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(0, 1.45fr) minmax(0, 1fr);
		align-items: center;
		gap: 1rem;
		block-size: var(--nt-player-h);
		padding-inline: 1.45rem;
		background: var(--nt-bg-raised);
		border-block-start: 1px solid color-mix(in srgb, var(--nt-accent) 45%, var(--nt-border));
		box-shadow: 0 -8px 25px rgb(0 0 0 / 0.06);
	}
	.nt-player-track {
		display: flex;
		align-items: center;
		gap: .7rem;
		color: var(--nt-fg);
		text-decoration: none;
	}
	.nt-player-art { inline-size: 2.9rem; flex: none; }
	.nt-player-art :global(img) {
		display: block;
		inline-size: 100%;
		aspect-ratio: 1;
		object-fit: cover;
		border-radius: var(--nt-radius-md);
	}
	.nt-player-track .nt-player-identity { min-inline-size: 0; }
	.nt-player-identity :is(strong, small) {
		display: block;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		line-height: var(--nt-leading-sm);
	}
	.nt-player-identity strong { font-size: .875rem; }
	.nt-player-identity small { font-size: .73rem; color: var(--nt-fg-muted); }
	.sticky .nt-library-player-controls { justify-content: center; gap: .47rem; }
	.sticky .nt-player-actions { justify-self: end; gap: .24rem; }
	.sticky .nt-library-transport {
		min-block-size: 0;
		border-radius: 50%;
		background: var(--nt-accent);
		color: var(--nt-accent-fg);
	}
	.nt-volume-trigger { display: none; }

	.nt-queue-drawer {
		position: fixed;
		inset: var(--nt-topbar-h) 0 calc(var(--nt-player-h) + var(--nt-tabbar-h)) auto;
		margin: 0;
		inline-size: min(var(--nt-panel-w), calc(100% - 1rem));
		max-block-size: none;
		padding: .9rem;
		overflow: auto;
		overscroll-behavior: contain;
		background: var(--nt-surface-pane);
		color: var(--nt-fg);
		border: 1px solid var(--nt-border);
		box-shadow: var(--nt-shadow-overlay);
	}
	.nt-queue-drawer::backdrop { background: var(--nt-scrim); }
	.nt-queue-drawer header { display: flex; align-items: center; justify-content: space-between; }
	.nt-queue-drawer ol { padding: 0; list-style: none; }
	.nt-queue-drawer li button { display: grid; inline-size: 100%; text-align: start; overflow-wrap: anywhere; }
	.nt-queue-drawer li button:hover { background: var(--nt-surface-hover); }
	.nt-queue-drawer li button[aria-current] { color: var(--nt-accent); background: var(--nt-accent-tint); }

	@media (max-width: 799px) {
		.nt-player-row.sticky {
			grid-template-columns: minmax(0, 1fr) auto auto;
			gap: 0 .16rem;
			padding-inline: .48rem;
		}
		.sticky .nt-player-primary { display: contents; }
		.sticky .nt-library-player-controls { grid-area: 1 / 2; gap: 0; }
		.sticky :global(.nt-player-seek) { grid-area: 2 / 1 / auto / -1; }
		.sticky .nt-player-actions { grid-area: 1 / 3; gap: 0; }
		.nt-player-art { inline-size: 2.36rem; }
		.nt-player-identity strong { font-size: .76rem; }
		.nt-player-expand { display: none; }
		.sticky .nt-volume-trigger { display: inline-grid; }
		.sticky .nt-volume {
			display: none;
			position: absolute;
			inset: auto .5rem calc(100% + .5rem) auto;
			padding: .65rem;
			border: 1px solid var(--nt-border);
			border-radius: var(--nt-radius);
			background: var(--nt-bg-raised);
			box-shadow: var(--nt-shadow-overlay);
		}
		.sticky .nt-volume:is(.volume-open, :focus-within) { display: block; }
	}
</style>
