<script lang="ts">
	import { afterNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import { displayArtist, displayTitle } from '#lib/library/order.js';
	import Icon from '#lib/design/Icon.svelte';
	import Artwork from '#lib/player/Artwork.svelte';
	import PlaybackView from '#lib/player/AudioPlaybackView.svelte';
	import { getAppPlayer } from '#lib/player/AppPlayer.svelte';
	import PlayerTransport from '#lib/player/PlayerTransport.svelte';
	import PlayerSeek from '#lib/player/PlayerSeek.svelte';
	import PlaybackSpeedControl from '#lib/player/PlaybackSpeedControl.svelte';
	import SleepTimerControls from '#lib/player/SleepTimerControls.svelte';
	import CurrentTrackFavorite from '#lib/player/CurrentTrackFavorite.svelte';
	import LyricsPanel, { type TrackLyrics } from '#lib/player/LyricsPanel.svelte';
	import { currentTrack } from '#lib/player/queue.js';

	// No route loader supplies lyrics yet. This is a presentation input only.
	let { lyrics = null }: { lyrics?: TrackLyrics | null } = $props();

	const player = getAppPlayer();
	const { queue, media, currentFavorite } = player;
	const { absoluteSeek, playbackStatus, speed, sleepTimer } = media;
	const speedState = speed.state;
	const streamUrl = $derived(player.streamFor(track));
	const track = $derived(currentTrack($queue));
	const artist = $derived(track ? displayArtist(track) : null);
	let heading: HTMLHeadingElement | undefined = $state();
	let fullscreenButton: HTMLButtonElement | undefined = $state();
	let fullscreenAvailable = $state(false);
	let fullscreenActive = $state(false);
	let fullscreenPending = $state(false);
	let fullscreenFailure = $state('');
	let toggleFullscreen: (() => Promise<void>) | undefined;

	function observeFullscreen(surface: HTMLElement) {
		const doc = surface.ownerDocument;
		const ownsFullscreen = () => doc.fullscreenElement === surface;
		let disposed = false;
		fullscreenAvailable = doc.fullscreenEnabled === true &&
			typeof surface.requestFullscreen === 'function' && typeof doc.exitFullscreen === 'function';
		if (!fullscreenAvailable) fullscreenFailure = 'Full screen is unavailable in this browser.';

		function syncFullscreen() {
			const active = ownsFullscreen();
			if (active === fullscreenActive) return;
			fullscreenActive = active;
			fullscreenFailure = '';
			if (!surface.isConnected || (!active && doc.fullscreenElement)) return;
			// On exit without a track the control will unmount, even if it is still visible now.
			const control = active || track ? fullscreenButton : undefined;
			const focusTarget = control?.getClientRects().length ? control : heading;
			focusTarget?.focus({ preventScroll: true });
		}

		async function releaseFullscreen() {
			if (!ownsFullscreen()) return;
			try {
				await doc.exitFullscreen();
			} catch {
				// The browser may already be exiting as it removes the surface.
			}
		}

		toggleFullscreen = async () => {
			if (disposed || !surface.isConnected || !fullscreenAvailable || fullscreenPending) return;
			const exiting = ownsFullscreen();
			fullscreenPending = true;
			fullscreenFailure = '';
			try {
				if (exiting) await doc.exitFullscreen();
				else if (!doc.fullscreenElement) await surface.requestFullscreen();
			} catch {
				// A browser-driven change may have won the race. Read the actual owner below.
			}
			if (disposed) {
				// A request that settled after teardown must not retain the surface.
				void releaseFullscreen();
				return;
			}
			if (ownsFullscreen() === exiting) {
				fullscreenFailure = exiting ? 'Could not exit full screen.' : 'Could not enter full screen.';
			}
			fullscreenPending = false;
			syncFullscreen();
		};

		doc.addEventListener('fullscreenchange', syncFullscreen);
		return {
			destroy() {
				disposed = true;
				doc.removeEventListener('fullscreenchange', syncFullscreen);
				void releaseFullscreen();
			}
		};
	}

	afterNavigate(({ from }) => {
		if (from && from.route.id !== '/now-playing') heading?.focus();
	});
</script>

<svelte:head>
	<title>Now Playing — NNTune</title>
</svelte:head>

<main class="nt-wrap expanded" id="main-content" use:observeFullscreen>
	<header class="expanded-header">
		{#if page.state.nowPlayingFromMini === true}
			<button type="button" class="nt-button nt-button--ghost route-button" onclick={() => history.back()}>
				<Icon name="arrow-left" size={16} /> Back
			</button>
		{:else}
			<a class="nt-button nt-button--ghost route-button" href="/library">Your Library</a>
		{/if}
		<h1 tabindex="-1" bind:this={heading}>Now Playing</h1>
		{#if track || fullscreenActive || fullscreenPending}
			<button
				bind:this={fullscreenButton}
				type="button"
				class="nt-button nt-button--ghost route-button fullscreen-control"
				aria-disabled={!fullscreenAvailable || fullscreenPending}
				onclick={() => toggleFullscreen?.()}
			>
				<Icon name="maximize" size={16} />
				{fullscreenActive ? 'Exit full screen' : 'Full screen'}
			</button>
		{/if}
	</header>
	<p class="fullscreen-control status" role="status">{track || fullscreenActive || fullscreenPending ? fullscreenFailure : ''}</p>

	{#if track}
		<PlaybackView {track}>
			<div class="media-view" data-testid="expanded-media">
				<div class="artwork">
					<Artwork />
				</div>
				<div class="track-details">
					<div class="track-heading">
						<h2>{displayTitle(track)}</h2>
						{#if streamUrl || player.privateListening}
							<CurrentTrackFavorite {currentFavorite} snapshot={$queue} statusOnly={false} />
						{/if}
					</div>
					{#if artist || track.album}
						<p class="artist">
							{#if artist}<span>{artist}</span>{/if}{#if track.album}{artist ? ' · ' : ''}{track.album}{/if}
						</p>
					{/if}
					{#if streamUrl || player.privateListening}
						<div class="expanded-controls" data-testid="expanded-controls">
							{#key $absoluteSeek.attachment}<PlayerSeek state={$absoluteSeek} seek={media.seek} compact />{/key}
							<PlayerTransport playbackStatus={streamUrl ? $playbackStatus : 'paused'}
								playCurrent={media.playCurrent} pauseCurrent={media.pauseCurrent} retryCurrent={media.retryCurrent}
								previous={media.previousFromTransport} next={() => media.nextFromQueue('system')}
								hasNext={$queue.currentIndex < $queue.tracks.length - 1} compact large />
							{#if streamUrl}
								<div class="playback-settings">
									<PlaybackSpeedControl value={$speedState.rate === null ? null : String($speedState.rate)}
										feedback={$speedState.feedback} onchange={(control) => { control.value = String(speed.set(Number(control.value)) ?? ''); }} />
									<details>
										<summary>Sleep timer</summary>
										<section aria-label="Sleep timer">
											<SleepTimerControls {...$sleepTimer} start={sleepTimer.start} cancel={sleepTimer.cancel} />
										</section>
									</details>
								</div>
							{/if}
						</div>
					{/if}
					<LyricsPanel trackId={track.id} {lyrics} />
				</div>
			</div>
		</PlaybackView>
	{:else}
		<p>Nothing playing. Choose a track in Your Library.</p>
	{/if}
</main>

<style>
	.expanded {
		container: expanded / inline-size;
		inline-size: 100%;
		max-inline-size: none;
		min-inline-size: 0;
		padding: var(--nt-space-3) var(--nt-space-4) var(--nt-space-5);
		background: radial-gradient(ellipse at 22% 45%, var(--nt-accent-tint), transparent 65%);
		overflow-wrap: anywhere;
	}
	.expanded:fullscreen {
		overflow: auto;
		background-color: var(--nt-bg);
	}
	.expanded-header {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr);
		align-items: center;
		gap: var(--nt-space-2);
	}
	h1 { grid-column: 2; margin: 0; font-size: 1.125rem; }
	.status { margin-block: var(--nt-space-2) 0; text-align: end; }
	.status:empty { margin: 0; }
	.route-button {
		justify-self: start;
		display: inline-flex;
		align-items: center;
		gap: var(--nt-space-2);
		min-block-size: var(--nt-control);
		padding-inline: var(--nt-space-2);
		font: inherit;
	}
	.expanded-header .fullscreen-control { justify-self: end; }
	.media-view {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		align-items: center;
		gap: var(--nt-space-4);
		max-inline-size: 68rem;
		margin-inline: auto;
		padding-block-start: clamp(1rem, 5dvh, 4rem);
	}
	@container expanded (inline-size >= 44rem) {
		.media-view {
			grid-template-columns: minmax(0, 1.1fr) minmax(0, 1fr);
			gap: clamp(2rem, 5vi, 5rem);
			padding-block: clamp(2rem, 10dvh, 8rem);
		}
	}
	@media (max-width: 799px) {
		.expanded:not(:fullscreen) .fullscreen-control { display: none; }
		.expanded { padding-inline: var(--nt-space-3); }
	}
	.artwork {
		aspect-ratio: 1;
		max-inline-size: 31rem;
		inline-size: 100%;
		justify-self: center;
		border-radius: var(--nt-radius-pane);
		background: var(--nt-bg-raised);
		box-shadow: var(--nt-shadow-overlay);
	}
	.expanded:fullscreen .artwork { max-inline-size: 62dvh; }
	.artwork :global(img) {
		display: block;
		inline-size: 100%;
		block-size: 100%;
		object-fit: cover;
		border-radius: inherit;
	}
	.track-details { min-inline-size: 0; }
	.track-details h2 {
		font-size: clamp(1.9rem, 1.4rem + 3vi, 3.5rem);
		line-height: 1.06;
		margin-block: 0 var(--nt-space-2);
	}
	.track-heading { display: flex; justify-content: space-between; align-items: baseline; gap: var(--nt-space-2); }
	.expanded-controls { display: grid; gap: var(--nt-space-3); }
	.playback-settings {
		display: grid;
		gap: var(--nt-space-2);
		padding: var(--nt-space-2);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius-pane);
		background: var(--nt-bg-raised);
	}
	.playback-settings summary { min-block-size: var(--nt-control); align-content: center; cursor: pointer; }
	.artist { color: var(--nt-fg-muted); margin-block: 0 var(--nt-space-4); }
</style>
