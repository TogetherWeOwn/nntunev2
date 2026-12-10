<script lang="ts">
	import { afterNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import { displayArtist, displayTitle } from '#lib/library/order.js';
	import { openCredits } from '#lib/catalogue/openCredits.js';
	import Icon from '#lib/design/Icon.svelte';
	import { recordingIds } from '#lib/library/playlist-rows.js';
	import Artwork from '#lib/player/Artwork.svelte';
	import FormatBadge, { sourceIsFlac } from '#lib/player/FormatBadge.svelte';
	import PlaybackView from '#lib/player/AudioPlaybackView.svelte';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import PlayerTransport from '#lib/player/PlayerTransport.svelte';
	import PlayerSeek from '#lib/player/PlayerSeek.svelte';
	import LyricsPanel, { type TrackLyrics } from '#lib/player/LyricsPanel.svelte';
	import { getShellAppearance } from '#lib/shell/appearance.js';

	// A loader can supply verified local cues for the current queue entry.
	let { lyrics = null }: { lyrics?: TrackLyrics | null } = $props();

	const player = getAppPlayer();
	const appearanceControl = getShellAppearance()?.();
	const { media } = player;
	const { absoluteSeek, speed, sleepTimer } = media;
	const speedState = speed.state;
	const { track, streamUrl, canPlay } = $derived(player.selection);
	const lossless = $derived(sourceIsFlac(streamUrl));
	const paused = $derived(player.transportStatus === 'paused');
	const artist = $derived(track ? displayArtist(track) : null);
	const songId = $derived(recordingIds([track ?? undefined])[0]);
	// The entry's showLyrics opens lyrics for the track playing on arrival only, not every later track.
	const arrivedOn = player.selection.track?.id;
	let controls = $state.raw<typeof import('#lib/player/appPlayerControls.js')>();
	let controlsUnavailable = $state(false);
	$effect(() => {
		if (!canPlay || controls) return;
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
				<span class="back-arrow"><Icon name="arrow-left" size={16} /></span><span class="back-chevron"><Icon name="chevron-down" size={20} /></span> <span class="back-label">Back</span>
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
				<figure class="artwork" class:paused>
					<Artwork src={track.artworkUrl} eager sizes="(max-width: 48rem) 20.5rem, 36rem" />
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
						{#if canPlay && controls}
							<div class="favorite"><controls.ExpandedTrackFavorite /></div>
						{/if}
						{#if songId}<button type="button" class="credits-link" onclick={() => void openCredits(songId)}>Show credits</button>{/if}
					</div>
					{#if canPlay}
						<div class="expanded-controls" data-testid="expanded-controls">
							{#key $absoluteSeek.attachment}<PlayerSeek state={$absoluteSeek} seek={media.seek} compact stacked />{/key}
							<PlayerTransport compact large />
							{#if streamUrl && controls}
								<div class="playback-settings">
									<controls.PlaybackSpeedControl value={$speedState.rate === null ? null : String($speedState.rate)}
										feedback={$speedState.feedback} onchange={(control) => { control.value = String(speed.set(Number(control.value)) ?? ''); }} />
									<section aria-label="Sleep timer">
										<controls.SleepTimerControls {...$sleepTimer} start={sleepTimer.start} cancel={sleepTimer.cancel} collapsible />
									</section>
									<a href="/settings#playback">Equalizer, crossfade and more in Settings</a>
								</div>
							{/if}
							{#if controlsUnavailable}
								<p role="status">Some playback controls could not load. Reload to try again.</p>
							{/if}
						</div>
					{/if}
					{#key track.id}
						<LyricsPanel trackId={track.id} {lyrics} positionMs={$absoluteSeek.elapsed * 1000} startOpen={page.state.showLyrics === true && track.id === arrivedOn} />
					{/key}
					<a class="queue-link" href="/library"><Icon name="list-music" size={17} /> Queue</a>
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
		position: relative;
		isolation: isolate;
		line-height: normal;
		overflow-wrap: anywhere;
	}
	/* The shell paints every <main> with the pane colour, so the accent gradient sits behind the content instead. */
	.expanded::before {
		content: '';
		position: absolute;
		inset: 0;
		z-index: -1;
		background: linear-gradient(to bottom, color-mix(in srgb, var(--nt-accent) 30%, var(--nt-shell-pane)), var(--nt-shell-pane) 85%);
	}
	.expanded:fullscreen { overflow: auto; }
	.expanded-header {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr);
		align-items: center;
		min-block-size: var(--nt-topbar-h);
		padding-inline: 2.25rem;
	}
	h1 { margin: 0; color: var(--nt-fg); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); }
	.status { margin-block: var(--nt-space-2) 0; text-align: end; }
	.status:empty { margin: 0; }
	.route-button {
		justify-self: start;
		display: inline-flex;
		align-items: center;
		gap: .48rem;
		min-block-size: 2.36rem;
		padding-inline: .8rem;
		border-radius: var(--nt-radius-pill);
		background: var(--nt-surface-tint);
		color: var(--nt-fg);
		font: 700 .81rem var(--nt-font);
		white-space: nowrap;
		cursor: pointer;
	}
	.route-button:hover { background: var(--nt-surface-tint-hover); }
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
		border-radius: var(--nt-radius-sm);
		background: var(--nt-shell-elevated);
		box-shadow: 0 16px 48px rgb(0 0 0 / .5);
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
		letter-spacing: -.04em;
		line-height: 1.02;
	}
	.artist { margin: .5rem 0 0; color: var(--nt-fg-muted); font-size: var(--nt-text-base); }
	.artist strong { color: var(--nt-fg); }
	.credits-link { justify-self: start; padding: 0; border: 0; background: none; color: var(--nt-fg-muted); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); cursor: pointer; }
	.credits-link:hover { color: var(--nt-fg); text-decoration: underline; }
	.favorite { position: absolute; inset: auto 0 .1rem auto; }
	.expanded-controls { display: grid; margin-block-start: 1.15rem; }
	.expanded-controls :global(.nt-player-transport) { margin: .83rem 0 1.35rem; }
	.playback-settings { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: .65rem; }
	.playback-settings > :global(div:has(> select)), .playback-settings > section {
		min-inline-size: 0;
		padding: .41rem .75rem;
		border-radius: var(--nt-radius-pane);
		background: var(--nt-surface-tint);
		color: var(--nt-fg);
		font-size: .76rem;
		font-weight: 700;
	}
	.playback-settings > :global(div:has(> select)) { display: grid; grid-template-columns: 1fr auto; align-items: center; gap: .45rem; }
	.playback-settings :global(select), .playback-settings :global(summary) { min-block-size: 1.9rem; }
	.playback-settings :global(p) { grid-column: 1 / -1; margin: .3rem 0 0; }
	@media (width >= 44rem) {
		.media-view:has(:global(details.lyrics[open])) { block-size: max(calc(100dvh - var(--nt-topbar-h)), 34rem); grid-template-rows: minmax(0, 1fr); }
		.media-view:has(:global(details.lyrics[open])) .track-details { display: flex; flex-direction: column; align-self: safe center; max-block-size: 100%; }
		.track-details > :global(details.lyrics[open]) { min-block-size: 8rem; }
	}
	@media (width <= 55rem) { .media-view { gap: 1.65rem; } }
	@media (width < 50rem) { .fullscreen-unavailable .fullscreen-control { display: none; } }
	@media (width < 44rem) {
		.media-view { display: block; min-block-size: auto; padding: .85rem .95rem 1.3rem; }
		.artwork { inline-size: min(100%, 20.5rem); margin-inline: auto; }
		.artwork figcaption { display: none; }
		.track-details { margin-block: 1.12rem 0; }
		.track-details > :global(details.lyrics[open]) { max-block-size: calc(100dvh - var(--nt-topbar-h) - 1rem); }
	}
	.queue-link, .back-chevron { display: none; }
	@media (width < 50rem) {
		.queue-link {
			display: inline-flex;
			align-items: center;
			gap: .5rem;
			min-block-size: 2.75rem;
			margin-block-start: var(--nt-space-2);
			padding-inline: .9rem;
			border-radius: var(--nt-radius-pill);
			background: var(--nt-surface-tint);
			color: var(--nt-fg);
			font-weight: 700;
			text-decoration: none;
		}
	}
	@media (width <= 40rem) {
		.expanded-header { min-block-size: 3.5rem; padding-inline: .25rem; }
		.expanded-header h1 { font-size: .875rem; }
		.route-button { min-block-size: 2.35rem; padding-inline: .5rem; }
		.back-arrow { display: none; }
		.back-chevron { display: contents; }
		.back-label { position: absolute; inline-size: 1px; block-size: 1px; overflow: hidden; clip-path: inset(50%); }
		.expanded-header > button.route-button:first-child { inline-size: 3rem; justify-content: center; border: 0; background: transparent; }
		.focus-actions { gap: .2rem; }
		.fullscreen-control span { display: none; }
		.media-view { padding-inline: var(--nt-space-4); }
		.artwork { inline-size: 100%; max-inline-size: 26rem; transition: transform .3s cubic-bezier(.3, 0, 0, 1); }
		.artwork.paused { transform: scale(.85); }
		.track-details { display: flex; flex-direction: column; }
		.expanded-controls { display: contents; }
		.expanded-controls :global(.nt-player-seek) { order: 1; margin-block-start: var(--nt-space-3); }
		.expanded-controls :global(.nt-player-transport) { order: 2; margin: .5rem 0 var(--nt-space-3); --nt-player-icon-size: 2.75rem; }
		.expanded-controls :global(.nt-player-transport .play-pause) { --nt-player-icon-size: 4rem; }
		.track-details > :global(details), .queue-link { order: 3; }
		.playback-settings { order: 4; margin-block-start: var(--nt-space-3); }
		.track-heading .nt-workbench-eyebrow { margin-block-end: .3rem; font-size: .62rem; }
		.track-heading h2 { font-size: 1.25rem; font-weight: 700; letter-spacing: 0; }
		.artist { margin-block-start: .26rem; font-size: .875rem; }
		.playback-settings > :global(div:has(> select)), .playback-settings > section { padding: .32rem .45rem; }
	}
</style>
