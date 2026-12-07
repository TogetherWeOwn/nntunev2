<script lang="ts">
	import { afterNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import { browserStorage } from '#lib/library/cache.js';
	import { displayArtist, displayTitle } from '#lib/library/order.js';
	import Icon from '#lib/design/Icon.svelte';
	import Artwork from '#lib/player/Artwork.svelte';
	import FormatBadge, { sourceIsFlac } from '#lib/player/FormatBadge.svelte';
	import PlaybackView from '#lib/player/AudioPlaybackView.svelte';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import PlayerTransport from '#lib/player/PlayerTransport.svelte';
	import PlayerSeek from '#lib/player/PlayerSeek.svelte';
	import LyricsPanel, { type TrackLyrics } from '#lib/player/LyricsPanel.svelte';
	import { currentTrack, shuffleUpcoming } from '#lib/player/queue.js';
	import { getShellAppearance } from '#lib/shell/appearance.js';

	// A loader can supply verified local cues for the current queue entry.
	let { lyrics = null }: { lyrics?: TrackLyrics | null } = $props();

	const player = getAppPlayer();
	const appearanceControl = getShellAppearance()?.();
	const { queue, media } = player;
	const { absoluteSeek, playbackStatus, repeat, speed, sleepTimer } = media;
	const speedState = speed.state;
	const track = $derived(currentTrack($queue));
	const streamUrl = $derived(player.streamFor(track));
	const hasPlaybackControls = $derived(Boolean(track && (streamUrl || player.privateListening)));
	const lossless = $derived(sourceIsFlac(streamUrl));
	const artist = $derived(track ? displayArtist(track) : null);
	let controls = $state.raw<typeof import('#lib/player/appPlayerControls.js')>();
	let controlsUnavailable = $state(false);
	$effect(() => {
		if (!hasPlaybackControls || controls) return;
		controlsUnavailable = false;
		let active = true;
		void import('#lib/player/appPlayerControls.js').then(
			(view) => { if (active) controls = view; },
			() => { if (active) controlsUnavailable = true; }
		);
		return () => { active = false; };
	});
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

	// Entering from another route hands focus to the heading. A superseded navigation
	// (Back then Forward before Back commits) reports `from` as this route even though
	// the user is returning, and Kit's focus reset has already dropped focus to the body.
	afterNavigate(({ from }) => {
		const focusReset = !document.activeElement || document.activeElement === document.body;
		if (from && (from.route.id !== '/now-playing' || focusReset)) heading?.focus();
	});
</script>

<svelte:head>
	<title>Now Playing — NNTune</title>
</svelte:head>

<main class="expanded" class:fullscreen-unavailable={!fullscreenAvailable} id="main-content" use:observeFullscreen>
	<header class="expanded-header">
		{#if page.state.nowPlayingFromMini === true}
			<button type="button" class="nt-button nt-button--ghost route-button" onclick={() => history.back()}>
				<Icon name="arrow-left" size={16} /> Back
			</button>
		{:else}
			<a class="nt-button nt-button--ghost route-button" href="/library">Your Library</a>
		{/if}
		<h1 tabindex="-1" bind:this={heading}>Now Playing</h1>
		<div class="focus-actions">
			{@render appearanceControl?.()}
			{#if track || fullscreenActive || fullscreenPending}
				<button
					bind:this={fullscreenButton}
					type="button"
					class="nt-button nt-button--ghost route-button fullscreen-control"
					aria-label={fullscreenActive ? 'Exit full screen' : 'Full screen'}
					aria-disabled={!fullscreenAvailable || fullscreenPending}
					onclick={() => toggleFullscreen?.()}
				>
					<Icon name="maximize" size={18} />
					<span>{fullscreenActive ? 'Exit full screen' : 'Full screen'}</span>
				</button>
			{/if}
		</div>
	</header>
	<p class="fullscreen-control status" role="status">{track || fullscreenActive || fullscreenPending ? fullscreenFailure : ''}</p>

	{#if track}
		<PlaybackView {track}>
			<div class="media-view" data-testid="expanded-media" data-player-shortcut-scope>
				<figure class="artwork">
					<Artwork src={track.artworkUrl} />
					{#if track.album || lossless}<figcaption><span>{track.album ?? ''}</span>{#if lossless}<FormatBadge label="LOSSLESS FLAC" />{/if}</figcaption>{/if}
				</figure>
				<div class="track-details">
					<div class="track-heading">
						{#if lossless}<p class="nt-workbench-eyebrow">Lossless FLAC</p>{/if}
						<h2>{displayTitle(track)}</h2>
						{#if artist || track.album}
							<p class="artist">
								{#if artist}<strong>{artist}</strong>{/if}{#if track.album}{artist ? ' · ' : ''}{track.album}{/if}
							</p>
						{/if}
						{#if hasPlaybackControls && controls}
							<div class="favorite"><controls.ExpandedTrackFavorite /></div>
						{/if}
					</div>
					{#if hasPlaybackControls}
						<div class="expanded-controls" data-testid="expanded-controls">
							{#key $absoluteSeek.attachment}<PlayerSeek state={$absoluteSeek} seek={media.seek} compact stacked />{/key}
							<PlayerTransport playbackStatus={streamUrl ? $playbackStatus : 'paused'}
								playCurrent={media.playCurrent} pauseCurrent={media.pauseCurrent} retryCurrent={media.retryCurrent}
								previous={media.previousFromTransport} next={() => media.nextFromQueue('system')}
								hasNext={$queue.currentIndex < $queue.tracks.length - 1} compact large>
								{#snippet before()}
									<button class="nt-player-icon" type="button" aria-label="Shuffle upcoming" title="Shuffle upcoming"
										disabled={$queue.tracks.length - $queue.currentIndex < 3}
										onclick={() => player.replaceQueue(shuffleUpcoming(queue.snapshot))}><Icon name="shuffle" size={18} /></button>
								{/snippet}
								{#snippet after()}
									<button class="nt-player-icon repeat" type="button" aria-label="Repeat" title={$repeat === 'one' ? 'Repeat track' : 'Repeat queue'}
										aria-pressed={$repeat !== 'off'}
										aria-describedby={$repeat === 'off' ? undefined : 'nt-repeat-mode'}
										onclick={() => media.setRepeat($repeat === 'off' ? 'queue' : 'off', browserStorage('local'))}>
										<Icon name={$repeat === 'one' ? 'repeat-1' : 'repeat'} size={18} />
									</button>
									<span id="nt-repeat-mode" hidden>{$repeat === 'one' ? 'Current track' : 'Entire queue'}</span>
								{/snippet}
							</PlayerTransport>
							{#if streamUrl && controls}
								<div class="playback-settings">
									<controls.PlaybackSpeedControl value={$speedState.rate === null ? null : String($speedState.rate)}
										feedback={$speedState.feedback} onchange={(control) => { control.value = String(speed.set(Number(control.value)) ?? ''); }} />
									<section aria-label="Sleep timer">
										<controls.SleepTimerControls {...$sleepTimer} start={sleepTimer.start} cancel={sleepTimer.cancel} collapsible />
									</section>
								</div>
							{/if}
							{#if controlsUnavailable}
								<p role="status">Some playback controls could not load. Reload to try again.</p>
							{/if}
						</div>
					{/if}
					{#key track.id}
						<LyricsPanel trackId={track.id} {lyrics} positionMs={$absoluteSeek.elapsed * 1000} />
					{/key}
				</div>
			</div>
		</PlaybackView>
	{:else}
		<p>Nothing playing. Choose a track in Your Library.</p>
	{/if}
</main>

<style>
	.expanded {
		display: flex;
		flex-direction: column;
		min-block-size: 100dvh;
		background: radial-gradient(ellipse at 26% 31%, var(--nt-accent-tint), transparent 72%) no-repeat 0 var(--nt-topbar-h) / 100% min(48rem, 100%), var(--nt-bg);
		line-height: normal;
		overflow-wrap: anywhere;
	}
	.expanded:fullscreen { overflow: auto; }
	.expanded-header {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr);
		align-items: center;
		min-block-size: var(--nt-topbar-h);
		padding-inline: 2.25rem;
		border-block-end: 1px solid var(--nt-border);
		background: var(--nt-bg);
	}
	h1 { margin: 0; font-size: 1rem; letter-spacing: .01em; }
	.status { margin-block: var(--nt-space-2) 0; text-align: end; }
	.status:empty { margin: 0; }
	.route-button {
		justify-self: start;
		display: inline-flex;
		align-items: center;
		gap: .48rem;
		min-block-size: 2.36rem;
		padding-inline: .8rem;
		border-radius: .55rem;
		background: var(--nt-bg-raised);
		color: var(--nt-fg);
		font: 700 .81rem var(--nt-font);
		white-space: nowrap;
		cursor: pointer;
	}
	.route-button:hover { background: var(--nt-surface-hover); }
	.focus-actions { display: flex; justify-content: end; gap: .52rem; }
	.expanded:fullscreen .focus-actions :global(.nt-appearance-control) { display: none; }
	.media-view {
		display: grid;
		grid-template-columns: minmax(0, 1.08fr) minmax(0, .92fr);
		align-items: center;
		gap: clamp(1.6rem, 6cqw, 6.25rem);
		inline-size: min(100%, 75rem);
		min-block-size: calc(100dvh - var(--nt-topbar-h));
		margin-inline: auto;
		padding: clamp(1.6rem, 6dvh, 5.5rem) clamp(1.3rem, 4.75cqw, 4.75rem) 2rem;
	}
	.artwork { min-inline-size: 0; margin: 0; }
	.artwork :global(img), .artwork :global([data-testid='track-artwork-fallback']) {
		display: block;
		inline-size: 100%;
		aspect-ratio: 1;
		object-fit: cover;
		border-radius: 1.05rem;
		background: var(--nt-bg-raised);
		box-shadow: 0 18px 48px #1016293d;
	}
	.artwork figcaption { display: flex; align-items: center; justify-content: space-between; gap: .5rem; margin-top: .8rem; color: var(--nt-fg-muted); font-size: .76rem; }
	.expanded:fullscreen .artwork { max-inline-size: 62dvh; }
	.track-details { min-inline-size: 0; margin-block-end: clamp(0rem, 18dvh, 10rem); }
	.track-heading { position: relative; padding-inline-end: 2.5rem; }
	.track-heading .nt-workbench-eyebrow { margin: 0 0 .55rem; color: var(--nt-accent); }
	.track-heading h2 {
		margin: 0;
		font-size: clamp(2.1rem, 1.2rem + 3.2cqw, 4.1rem);
		font-weight: 800;
		letter-spacing: -.064em;
		line-height: 1.02;
	}
	.artist { margin: .5rem 0 0; color: var(--nt-fg-muted); font-size: .97rem; }
	.artist strong { color: var(--nt-fg); }
	.favorite { position: absolute; inset: auto 0 .1rem auto; }
	.expanded-controls { display: grid; margin-block-start: 1.15rem; }
	.expanded-controls :global(.nt-player-transport) { margin: .83rem 0 1.35rem; }
	.playback-settings { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: .65rem; }
	.playback-settings > :global(div:has(> select)), .playback-settings > section {
		min-inline-size: 0;
		padding: .41rem .55rem;
		border: 1px solid var(--nt-border);
		border-radius: .62rem;
		background: var(--nt-bg-raised);
		color: var(--nt-fg-muted);
		font-size: .76rem;
		font-weight: 700;
	}
	.playback-settings > :global(div:has(> select)) { display: grid; grid-template-columns: 1fr auto; align-items: center; gap: .45rem; }
	.playback-settings :global(select), .playback-settings :global(summary) { min-block-size: 1.9rem; }
	.playback-settings :global(p) { grid-column: 1 / -1; margin: .3rem 0 0; }
	@media (width <= 55rem) { .media-view { gap: 1.65rem; } }
	@media (width < 50rem) { .fullscreen-unavailable .fullscreen-control { display: none; } }
	@media (width < 44rem) {
		.media-view { display: block; min-block-size: auto; padding: .85rem .95rem 1.3rem; }
		.artwork { inline-size: min(100%, 20.5rem); margin-inline: auto; }
		.artwork figcaption { display: none; }
		.track-details { margin-block: 1.12rem 0; }
	}
	@media (width <= 40rem) {
		.expanded-header { min-block-size: 3.45rem; padding-inline: .55rem; }
		.expanded-header h1 { font-size: .89rem; }
		.route-button { min-block-size: 2.35rem; padding-inline: .5rem; }
		.focus-actions { gap: .2rem; }
		.fullscreen-control span { display: none; }
		.artwork :global(img) { border-radius: .8rem; }
		.track-heading h2 { font-size: 2.28rem; }
		.track-heading .nt-workbench-eyebrow { margin-block-end: .3rem; font-size: .62rem; }
		.artist { margin-block-start: .26rem; font-size: .83rem; }
		.expanded-controls { margin-block-start: .5rem; }
		.expanded-controls :global(.nt-player-transport) { margin: .48rem 0 .66rem; }
		.playback-settings > :global(div:has(> select)), .playback-settings > section { padding: .32rem .45rem; }
	}
</style>
