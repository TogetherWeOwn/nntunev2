<script lang="ts">
	import { creditFields } from '../catalogue/play.js';
	import Icon from '../design/Icon.svelte';
	import { formatDuration } from '../format.js';
	import { getAppPlayer } from './appPlayerContext.js';
	import ConnectPicker from './ConnectPicker.svelte';
	import DeviceIcon from './DeviceIcon.svelte';
	import { isPlaying } from './devices.js';

	const { connect } = getAppPlayer();
	const device = $derived(connect.remote);
	const trackId = $derived(device?.state?.track_id ?? undefined);
	const playing = $derived(!!device && isPlaying(device));
	let track = $state.raw<Awaited<ReturnType<typeof connect.track>>>(null);
	let now = $state(performance.now());
	let bar = $state<HTMLElement>();

	$effect(() => {
		const id = trackId;
		track = null;
		if (!id) return;
		let live = true;
		void connect.track(id).then((row) => { if (live) track = row && { ...row, artist: creditFields(row).artist }; });
		return () => { live = false; };
	});

	$effect(() => {
		if (!playing) return;
		const tick = setInterval(() => { now = performance.now(); }, 1000);
		return () => clearInterval(tick);
	});

	// The page, the player and toasts all sit clear of the bar, so they need the height its text wraps to.
	// `bind:offsetHeight` would do this too, but its helper ships to every page and puts /login over its size limit.
	$effect(() => {
		const shown = bar;
		if (!shown) return;
		const size = new ResizeObserver(() => document.documentElement.style.setProperty('--nt-listening-bar-h', `${shown.offsetHeight}px`));
		size.observe(shown);
		return () => size.disconnect();
	});

	// Play pressed while something waits brings up the wait. Its words take the focus, not a button: another Space or Enter
	// must not be the press that starts here anyway.
	let waiting = $state<HTMLElement>();
	$effect(() => { if (connect.called) waiting?.focus(); });

	const position = $derived(device ? connect.position(device, now, track?.duration_ms ?? undefined) : 0);
</script>

{#if connect.pending}
	{@const { label, kind, away, offered } = connect.pending}
	<section class="nt-listening-bar pending" class:away aria-label="Waiting for another device" data-testid="listening-bar" bind:this={bar}>
		<DeviceIcon {kind} size={18} />
		<span bind:this={waiting} class="text" role="status" tabindex="-1" id="nt-pending-text" data-testid="pending-text">
			<strong>{offered ? `Can’t reach ${label}` : away ? `Waiting for ${label}…` : 'Moving playback…'}</strong>
			{#if offered}<small>It may still be playing offline. Both could play at once.</small>
			{:else if away}<small>Starts here once it stops.</small>{/if}
		</span>
		{#if offered}
			<button type="button" class="pill" data-testid="play-anyway" aria-describedby="nt-pending-text" onclick={() => connect.playAnyway()}>Play here anyway</button>
		{/if}
		<button type="button" class="pill" data-testid="cancel-pending" onclick={() => connect.cancelPending()}>Cancel</button>
	</section>
{:else if connect.waiting}
	<section class="nt-listening-bar" aria-label="Listening on this device" data-testid="listening-bar" bind:this={bar}>
		<DeviceIcon size={18} />
		<span class="text"><strong>Listening on {connect.label}</strong></span>
		<ConnectPicker bar />
		<button type="button" class="pill" data-testid="tap-to-play" onclick={() => connect.tapToPlay()}>Tap to play here</button>
	</section>
{:else if device}
	<section class="nt-listening-bar" aria-label="Listening on another device" data-testid="listening-bar" bind:this={bar}>
		<DeviceIcon kind={device.kind} size={18} />
		<span class="text">
			<strong role="status">{connect.moving ? 'Moving playback…' : `Listening on ${device.label}`}</strong>
			{#if track}<small>{track.title}{track.artist ? ` — ${track.artist}` : ''} · {formatDuration(position / 1000)}</small>{/if}
		</span>
		<button type="button" class="icon" data-testid="remote-previous" disabled={connect.moving} aria-label="Previous"
			onclick={() => void connect.control('previous')}>
			<Icon name="skip-back" size={18} />
		</button>
		<button type="button" class="icon" data-testid="remote-play-pause" disabled={connect.moving} aria-label={playing ? 'Pause' : 'Play'}
			onclick={() => void connect.control(playing ? 'pause' : 'play')}>
			<Icon name={playing ? 'pause' : 'play'} size={18} />
		</button>
		<button type="button" class="icon" data-testid="remote-next" disabled={connect.moving} aria-label="Next"
			onclick={() => void connect.control('next')}>
			<Icon name="skip-forward" size={18} />
		</button>
		<label class="volume">
			<span class="nt-visually-hidden">Volume on {device.label}</span>
			<input type="range" min="0" max="100" value={device.state?.volume ?? 100} data-testid="remote-volume"
				onchange={(event) => void connect.setVolume(Number(event.currentTarget.value))} />
		</label>
		<ConnectPicker bar />
		<button type="button" class="pill" data-testid="play-here" disabled={connect.moving} onclick={() => void connect.playHereFromRemote()}>Play here</button>
	</section>
{/if}

<style>
	.nt-listening-bar {
		position: fixed;
		inset-inline: 0;
		bottom: calc(var(--nt-tabbar-h) + var(--nt-active-player-h, 0px) - var(--nt-listening-bar-h));
		z-index: var(--nt-z-player);
		display: flex;
		align-items: center;
		gap: var(--nt-space-2);
		min-block-size: 2.75rem;
		padding: var(--nt-space-1) var(--nt-space-3);
		background: var(--nt-accent);
		color: var(--nt-accent-fg);
	}
	:global(html:has(.nt-listening-bar)) { --nt-active-player-h: var(--nt-listening-bar-h); }
	:global(html:has(.nt-listening-bar):has(.nt-track-entry)) { --nt-active-player-h: calc(2.75rem + var(--nt-listening-bar-h)); }
	:global(html:has(.nt-listening-bar):has(.nt-player-row.sticky)) { --nt-active-player-h: calc(var(--nt-player-h) + var(--nt-listening-bar-h)); }
	.text { display: grid; flex: 1; min-inline-size: 0; line-height: 1.2; }
	.text:focus { outline: 2px solid currentColor; outline-offset: 2px; }
	.text strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 0.8125rem; font-weight: 800; }
	.text small { max-block-size: 7.2em; overflow-y: auto; overflow-wrap: anywhere; font-size: 0.75rem; opacity: 0.85; }
	button {
		display: inline-grid;
		place-items: center;
		min-block-size: 2rem;
		border: 0;
		color: inherit;
		font: inherit;
		cursor: pointer;
	}
	.icon { inline-size: 2rem; border-radius: 50%; background: transparent; }
	.icon:hover { background: rgb(0 0 0 / 0.15); }
	.pill {
		padding-inline: var(--nt-space-3);
		border: 1px solid currentColor;
		border-radius: var(--nt-radius-pill);
		background: transparent;
		font-size: 0.8125rem;
		font-weight: 700;
		white-space: nowrap;
	}
	.pill:hover { background: rgb(0 0 0 / 0.15); }
	button:disabled { cursor: default; opacity: 0.6; }
	.volume input { inline-size: 6rem; accent-color: currentColor; }
	@media (max-width: 799px) {
		.nt-listening-bar { inset-inline: var(--nt-space-2); flex-wrap: wrap; gap: var(--nt-space-1); border-radius: var(--nt-radius-pane); padding: var(--nt-space-1) var(--nt-space-2) var(--nt-space-2); }
		.nt-listening-bar:has(.icon) { min-block-size: 4.25rem; align-content: start; }
		.text { display: contents; }
		.text strong { flex: 1; }
		.text small { order: 1; flex-basis: 100%; }
		.nt-listening-bar > :global(svg:first-child) { display: none; }
		.volume { display: none; }
		/* It takes the focus, which nothing with `display: contents` can. */
		.pending .text { display: grid; }
		.away { justify-content: flex-end; }
		.away .text { flex-basis: 100%; }
	}
	@media (pointer: coarse) {
		button { min-block-size: 2.5rem; }
	}
</style>
