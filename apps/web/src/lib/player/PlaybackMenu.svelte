<script lang="ts">
	import { listener } from '../listener/index.svelte.js';
	import CrossfadeSlider from '../settings/CrossfadeSlider.svelte';
	import EqualizerControls from '../settings/EqualizerControls.svelte';
	import { getAppPlayer } from './appPlayerContext.js';
	import PlaybackSpeedControl from './PlaybackSpeedControl.svelte';
	import SleepTimerControls from './SleepTimerControls.svelte';

	const player = getAppPlayer();
	const { speed, sleepTimer } = player.media;
	const speedState = speed.state;
	let panel = $state<HTMLElement>();
	let opened = $state(false);

	function close(): void {
		panel?.hidePopover();
	}

	$effect(() => listener.onSwitch((reason) => {
		if (reason !== 'expired' && opened) close();
	}));
</script>

{#if !opened}<span class="nt-visually-hidden" aria-live="polite">{$sleepTimer.announcement}</span>{/if}

<div bind:this={panel} id="nt-playback-options" class="panel" popover="auto" role="group" aria-labelledby="nt-playback-options-title"
	ontoggle={(event) => { opened = (event as ToggleEvent).newState === 'open'; }}>
	<h2 id="nt-playback-options-title">Playback options</h2>
	<PlaybackSpeedControl value={$speedState.rate === null ? null : String($speedState.rate)}
		feedback={$speedState.feedback} onchange={(control) => { control.value = String(speed.set(Number(control.value)) ?? ''); }} />
	<section aria-label="Sleep timer">
		<h3>Sleep timer</h3>
		<SleepTimerControls {...$sleepTimer} start={sleepTimer.start} cancel={sleepTimer.cancel} />
	</section>
	<section aria-label="Sound">
		<h3>Sound</h3>
		<EqualizerControls />
		<CrossfadeSlider />
	</section>
	<footer>
		<a href="/settings#playback" onclick={close}>More in Settings</a>
		<button type="button" class="shortcuts" disabled={!player.tools}
			onclick={() => { close(); player.tools?.openShortcuts(document.getElementById('nt-player-options') ?? undefined); }}>Keyboard shortcuts</button>
	</footer>
</div>

<style>
	.panel {
		position: fixed;
		inset: auto var(--nt-space-3) calc(var(--nt-tabbar-h) + var(--nt-player-h) + var(--nt-space-2)) auto;
		inline-size: min(24rem, calc(100vw - 2 * var(--nt-space-3)));
		max-block-size: min(40rem, calc(100dvh - var(--nt-topbar-h) - var(--nt-tabbar-h) - var(--nt-player-h) - var(--nt-space-4)));
		margin: 0;
		padding: var(--nt-space-4);
		overflow-y: auto;
		overscroll-behavior: contain;
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius-dialog);
		background: var(--nt-shell-elevated);
		color: var(--nt-fg);
		box-shadow: var(--nt-shadow-overlay);
		font-size: var(--nt-text-sm);
	}
	.panel:popover-open { display: grid; gap: var(--nt-space-4); }
	h2 { margin: 0; font-size: var(--nt-text-lg); font-weight: var(--nt-weight-display); }
	h3 { margin: 0 0 var(--nt-space-2); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); color: var(--nt-fg-muted); text-transform: uppercase; letter-spacing: .06em; }
	section { display: grid; gap: var(--nt-space-3); }
	section h3 { margin-block-end: 0; }
	.panel :global(select) {
		min-block-size: 2.75rem;
		padding: var(--nt-space-2);
		border: 1px solid var(--nt-border);
		border-radius: 0.6rem;
		background: var(--nt-surface-pane);
		color: var(--nt-fg);
		font: inherit;
	}
	.panel :global(label) { font-weight: var(--nt-weight-strong); }
	.panel :global(p) { margin: var(--nt-space-1) 0 0; }
	footer { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--nt-space-3); }
	footer a { display: inline-flex; align-items: center; min-block-size: 2.75rem; color: var(--nt-accent); font-weight: var(--nt-weight-strong); }
	.shortcuts.shortcuts {
		min-block-size: 2.75rem;
		padding: 0 var(--nt-space-4);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius-pill);
		background: transparent;
		color: var(--nt-fg);
		font: var(--nt-weight-strong) var(--nt-text-sm) / 1 var(--nt-font);
		cursor: pointer;
	}
	.shortcuts:hover { background: var(--nt-surface-hover); }
	:is(a, .shortcuts):focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
</style>
