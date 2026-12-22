<script lang="ts">
	import type { Snippet } from 'svelte';
	import Icon from '../design/Icon.svelte';
	import Artwork from './Artwork.svelte';
	import FormatBadge, { sourceIsFlac } from './FormatBadge.svelte';
	import { displayArtist, displayTitle } from '../library/order.js';
	import { getAppPlayer } from './appPlayerContext.js';
	import { isLyricsTrackId } from './lyrics.js';
	import PlayerSeek from './PlayerSeek.svelte';
	import PlayerTransport from './PlayerTransport.svelte';
	import type { PlaybackStatus } from './mediaController.js';
	import { shellQueue } from '../shell/queue-panel.svelte.js';

	let {
		decoder, favoriteAction, connectAction, playbackMenu, sticky = false, expanded = false, openNowPlaying, volumeControls
	}: {
		decoder: Snippet;
		playbackMenu?: Snippet;
		volumeControls: Snippet<['controls' | 'status']>;
		openNowPlaying?: (event: MouseEvent) => void;
		favoriteAction?: Snippet<[statusOnly: boolean, compact?: boolean]>;
		connectAction?: Snippet;
		sticky?: boolean;
		expanded?: boolean;
	} = $props();
	const player = getAppPlayer();
	const { media, tools } = player;
	const { absoluteSeek: seekState, seek, seekFeedback, restart: restartCurrentTrack, jump: jumpRelative } = media;
	const { track: currentTrack, streamUrl } = $derived(player.selection);
	const playbackStatus = $derived(player.transportStatus);
	const progress = $derived($seekState.duration ? Math.min(1, $seekState.position / $seekState.duration) : 0);
	const { restartCanSeek, restartStatus, restartStatusVersion, jumpStatus, jumpStatusVersion } = $derived($seekFeedback);
	let volumeOpen = $state(false);
	let volumeFocused = $state(false);
	let volumeTrigger = $state<HTMLButtonElement>();
	const playerId = $props.id();
	const volumeId = playerId + '-volume';

	function closeVolume(event: KeyboardEvent): void {
		if (event.key !== 'Escape' || !(volumeOpen || volumeFocused) || !volumeTrigger?.getClientRects().length) return;
		event.preventDefault();
		volumeOpen = false;
		volumeTrigger?.focus();
	}

	$effect(() => {
		if (!sticky) volumeOpen = false;
	});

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
						<span class="nt-player-art" aria-hidden="true"><Artwork src={currentTrack.artworkUrl} eager /></span>
						<span class="nt-player-identity" data-testid="library-now-playing">
							<strong>{displayTitle(currentTrack)}</strong>{#if displayArtist(currentTrack)}<span class="nt-visually-hidden">{' — '}</span><small>{displayArtist(currentTrack)}</small>{/if}
						</span>
						{#if sourceIsFlac(streamUrl)}<span class="nt-format-micro"><FormatBadge micro /></span>{/if}
						<span class="nt-visually-hidden">Now Playing</span>
					</a>
					{@render favoriteAction?.(false, true)}
				</div>
			{:else}
				<p class="nt-player-identity" data-testid="library-now-playing">
					{displayTitle(currentTrack)}{#if displayArtist(currentTrack)}{' — '}{displayArtist(currentTrack)}{/if}
				</p>
			{/if}
		{/if}
		{#if !expanded}
			<div class="nt-player-primary">
				<PlayerTransport compact={sticky} />
				{#key $seekState.attachment}<PlayerSeek state={$seekState} {seek} compact={sticky} />{/key}
			</div>
		{/if}
		{#if sticky}<span class="nt-mini-progress" aria-hidden="true" style:--progress={progress}></span>{/if}
		<div class="nt-player-actions">
			{#if sticky && sourceIsFlac(streamUrl)}<span class="nt-format-desktop"><FormatBadge /></span>{/if}
			{#if sticky && currentTrack}
				{#if isLyricsTrackId(currentTrack.id)}
					<a class="nt-player-icon" href="/now-playing" id="nt-player-lyrics" data-lyrics aria-label="Lyrics" title="Lyrics"
						onclick={openNowPlaying}><Icon name="mic-vocal" size={18} /></a>
				{/if}
			{/if}
			{#if sticky}
				{#if shellQueue.wide}
					<button class="nt-player-icon" class:active={shellQueue.nowPlaying} type="button" id="nt-player-now"
						aria-label="Now playing view" title="Now playing view" aria-pressed={shellQueue.nowPlaying}
						onclick={() => { shellQueue.open = false; shellQueue.nowPlaying = !shellQueue.nowPlaying; }}>
						<Icon name="disc-3" size={18} />
					</button>
					<button class="nt-player-icon" class:active={shellQueue.open} type="button" id="nt-player-queue"
						aria-label="Queue" title="Queue" aria-pressed={shellQueue.open} onclick={() => { shellQueue.open = !shellQueue.open; }}>
						<Icon name="list-music" size={18} />
					</button>
				{:else}
					<a class="nt-player-icon" href="/queue" id="nt-player-queue" aria-label="Queue" title="Queue"><Icon name="list-music" size={18} /></a>
				{/if}
			{/if}
			{#if sticky}{@render playbackMenu?.()}{/if}
			{@render connectAction?.()}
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
			{#if sticky && tools?.miniPlayerSupported}
				<button class="nt-player-icon" class:active={tools.miniPlayerOpen} type="button" id="nt-player-mini"
					aria-label="Mini player" title="Mini player" aria-pressed={tools.miniPlayerOpen} onclick={tools.toggleMiniPlayer}>
					<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" focusable="false" aria-hidden="true"><rect x="3" y="4.5" width="18" height="15" rx="2"/><rect x="12" y="11.5" width="7" height="5" rx="1" fill="currentColor" stroke="none"/></svg>
				</button>
			{/if}
			{#if sticky}
				<a class="nt-player-icon nt-player-expand" id="nt-player-expand" href="/now-playing"
					aria-label="Expand to Now Playing" title="Expand to Now Playing" onclick={openNowPlaying}>
					<Icon name="maximize" size={18} />
				</a>
			{/if}
		</div>
	</div>
	<div class="nt-player-extras">
		{@render decoder()}
		<button class="nt-button nt-button--ghost nt-library-restart" type="button"
			data-testid="library-restart" disabled={!restartCanSeek}
			aria-describedby={restartCanSeek ? undefined : 'library-restart-hint'} onclick={restartCurrentTrack}>
			Restart current track
		</button>
		{#if !expanded && !sticky}{@render favoriteAction?.(false)}{/if}
		{@render favoriteAction?.(true)}
	</div>
	{#key $seekState.attachment}
		<p class="nt-seek-feedback" aria-live="polite" aria-atomic="true">
			{#if $seekState.seeking}<span aria-hidden="true">Seeking… </span>{/if}
			{#key $seekState.feedbackVersion}{#if $seekState.feedback}<span>{$seekState.feedback}</span>{/if}{/key}
		</p>
	{/key}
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
	.nt-library-restart {
		flex: 0 0 auto;
		min-height: 2.75rem;
		border: 0;
		cursor: pointer;
		font: inherit;
	}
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
		grid-template-columns: minmax(0, 3fr) minmax(0, 4fr) minmax(max-content, 3fr);
		align-items: center;
		gap: 1rem;
		block-size: var(--nt-player-h);
		padding-inline: var(--nt-space-3);
		background: var(--nt-shell-page);
	}
	.sticky .nt-player-primary { inline-size: 100%; max-inline-size: 45rem; justify-self: center; }
	.sticky [data-testid='mini-player'] { display: flex; align-items: center; gap: var(--nt-space-3); min-inline-size: 0; }
	.sticky .nt-player-track { min-inline-size: 0; }
	.nt-mini-progress { display: none; }
	.nt-player-track {
		display: flex;
		align-items: center;
		gap: .7rem;
		color: var(--nt-fg);
		text-decoration: none;
	}
	.nt-player-art { inline-size: 3.5rem; flex: none; }
	.nt-player-art :global(img) {
		display: block;
		inline-size: 100%;
		aspect-ratio: 1;
		object-fit: cover;
		border-radius: var(--nt-radius-sm);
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
	.nt-format-micro { display: none; }
	.sticky .nt-player-actions { justify-self: end; gap: .24rem; }
	.nt-volume-trigger { display: none; }
	@media (width < 70rem) { .nt-format-desktop { display: none; } }

	.nt-player-icon.active { position: relative; color: var(--nt-accent); }
	.nt-player-icon.active::after { content: ''; position: absolute; inset: auto calc(50% - 2px) 3px; inline-size: 4px; block-size: 4px; border-radius: 50%; background: currentColor; }

	@media (max-width: 799px) {
		.nt-player-row.sticky {
			position: fixed;
			inset: auto var(--nt-space-2) calc(var(--nt-tabbar-h) + var(--nt-space-2));
			grid-template-columns: minmax(0, 1fr) auto;
			gap: 0;
			block-size: 3.5rem;
			max-inline-size: 40rem;
			margin-inline: auto;
			padding: 0 0 0 var(--nt-space-2);
			overflow: hidden;
			border-radius: var(--nt-radius-pane);
			background: color-mix(in srgb, var(--nt-accent) 20%, var(--nt-surface-pane));
			box-shadow: var(--nt-shadow-overlay);
		}
		.sticky [data-testid='mini-player'] { display: contents; }
		.sticky .nt-player-track { grid-area: 1 / 1; }
		.sticky .nt-player-primary { display: contents; }
		.sticky :global(.nt-player-seek), .sticky .nt-player-actions,
		.sticky :global(.nt-player-transport button:not([data-testid='player-play-pause'])) { display: none; }
		.sticky :global(.nt-player-transport) { display: contents; }
		.sticky :global(.nt-player-transport .play-pause), .sticky :global(button[data-testid='player-favorite'][aria-pressed]) {
			inline-size: 3rem;
			block-size: 3.5rem;
			border: 0;
			border-radius: 0;
			background: transparent;
			color: var(--nt-fg);
		}
		.sticky :global(.nt-player-transport .play-pause) { grid-area: 1 / 3; }
		.sticky :global(button[data-testid='player-favorite']) { grid-area: 1 / 2; }
		.sticky :global(button[data-testid='player-favorite'][aria-pressed='true']) { color: var(--nt-accent); }
		.sticky :global(.play-pause svg) { inline-size: 1.75rem; block-size: 1.75rem; }
		.sticky :global(:is(a, button):focus-visible) { outline-offset: -2px; }
		.nt-mini-progress {
			position: absolute;
			inset: auto 0 0;
			block-size: 2px;
			background: linear-gradient(to right, var(--nt-accent) calc(var(--progress) * 100%), color-mix(in srgb, var(--nt-fg) 20%, transparent) 0);
		}
		.nt-player-track { gap: var(--nt-space-3); min-block-size: 3.5rem; }
		.nt-player-art { inline-size: 2.5rem; }
		.nt-player-art :global(img) { border-radius: var(--nt-radius-sm); }
		.nt-player-identity strong { font-size: .875rem; font-weight: 700; }
		.nt-player-identity small { font-size: .75rem; }
	}
</style>
