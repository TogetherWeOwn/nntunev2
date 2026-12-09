<script lang="ts">
	import { readable } from 'svelte/store';
	import { browserStorage } from '../library/cache.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import { PLAYBACK_SPEED_STORAGE_KEY, parsePlaybackSpeed } from '../player/playbackSpeed.js';
	import { playbackPrefs } from '../player/playbackPrefs.js';
	import CrossfadeSlider from './CrossfadeSlider.svelte';
	import EqualizerControls from './EqualizerControls.svelte';
	import Switch from './Switch.svelte';

	const player = (() => { try { return getAppPlayer(); } catch { return undefined; } })();
	const speedState = player?.media.speed.state ?? readable({ rate: null as number | null, feedback: '' });
	const presets = [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2];
	let chosen = $state(parsePlaybackSpeed(browserStorage('local')?.getItem(PLAYBACK_SPEED_STORAGE_KEY) ?? null));
	const speed = $derived($speedState.rate ?? chosen);
	const ids = $props.id();

	function chooseSpeed(value: string): void {
		const rate = Number(value);
		chosen = rate;
		if (player) player.media.speed.setDefault(rate);
		else try { browserStorage('local')?.setItem(PLAYBACK_SPEED_STORAGE_KEY, String(rate)); } catch { /* This visit still follows the choice. */ }
	}
</script>

<section aria-labelledby="{ids}-heading" id="playback">
	<h2 class="nt-workbench-heading" id="{ids}-heading">Playback</h2>
	<p>Applies to this browser.</p>

	<div class="stack">
		<div class="block">
			<CrossfadeSlider />
			<p class="hint">Fades one song into the next. Gapless playback is always on when the next song can be prepared.</p>
		</div>

		<div class="row">
			<div>
				<span id="{ids}-normalise">Normalize volume</span>
				<p class="hint" id="{ids}-normalise-hint">Plays loud and quiet songs at about the same volume.</p>
			</div>
			<Switch labelledby="{ids}-normalise" describedby="{ids}-normalise-hint" testid="normalise-switch"
				checked={$playbackPrefs.normalise}
				onchange={(normalise) => playbackPrefs.update((prefs) => ({ ...prefs, normalise }))} />
		</div>

		<div class="block">
			<EqualizerControls bands />
		</div>

		<div class="row">
			<div>
				<label for="{ids}-speed">Default playback speed</label>
				<p class="hint">For spoken-word and anything else you play faster or slower.</p>
			</div>
			<select id="{ids}-speed" data-testid="settings-playback-speed" value={String(speed)} onchange={(event) => chooseSpeed(event.currentTarget.value)}>
				{#if !presets.includes(speed)}<option value={String(speed)}>{speed}x</option>{/if}
				{#each presets as preset (preset)}<option value={String(preset)}>{preset}x</option>{/each}
			</select>
		</div>

		<div class="row">
			<div>
				<span>Keyboard shortcuts</span>
				<p class="hint">Space plays and pauses, and ? lists the rest.</p>
			</div>
			<button type="button" class="shortcuts" data-testid="settings-shortcuts" disabled={!player?.tools}
				onclick={(event) => player?.tools?.openShortcuts(event.currentTarget)}>View shortcuts</button>
		</div>
	</div>
</section>

<style>
	.stack { display: grid; gap: var(--nt-space-4); }
	.row { display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-px-16); }
	.row :is(span, label) { font-weight: var(--nt-weight-strong); }
	.hint { margin: var(--nt-space-px-4) 0 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	select { flex: none; }
	.shortcuts { flex: none; }
</style>
