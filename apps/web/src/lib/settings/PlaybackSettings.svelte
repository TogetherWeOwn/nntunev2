<script lang="ts">
	import { readable } from 'svelte/store';
	import { browserStorage } from '../library/cache.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import { PLAYBACK_SPEED_STORAGE_KEY, parsePlaybackSpeed } from '../player/playbackSpeed.js';
	import { playbackPrefs } from '../player/playbackPrefs.js';
	import CrossfadeSlider from './CrossfadeSlider.svelte';
	import EqualizerControls from './EqualizerControls.svelte';
	import { t } from './preferences.svelte.js';
	import SwitchRow from './SwitchRow.svelte';

	const player = (() => { try { return getAppPlayer(); } catch { return undefined; } })();
	const speedState = player?.media.speed.state ?? readable({ rate: null as number | null, feedback: '' });
	const presets = [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2];
	let chosen = $state(parsePlaybackSpeed(browserStorage('local')?.getItem(PLAYBACK_SPEED_STORAGE_KEY) ?? null));
	const speed = $derived($speedState.rate ?? chosen);
	const speedId = $props.id();
	const here = $derived(t('settings.thisBrowser'));

	function chooseSpeed(value: string): void {
		const rate = Number(value);
		chosen = rate;
		if (player) player.media.speed.setDefault(rate);
		else try { browserStorage('local')?.setItem(PLAYBACK_SPEED_STORAGE_KEY, String(rate)); } catch { /* This visit still follows the choice. */ }
	}
</script>

<div class="nt-row block">
	<CrossfadeSlider label={t('settings.crossfade.label')} off={t('settings.crossfade.off')} />
	<p>{t('settings.crossfade.hint')} {here}</p>
</div>

<SwitchRow id="normalise" label={t('settings.normalise.label')} hint={`${t('settings.normalise.hint')} ${here}`}
	checked={$playbackPrefs.normalise} onclick={() => playbackPrefs.update((prefs) => ({ ...prefs, normalise: !prefs.normalise }))} />

<div class="nt-row block">
	<EqualizerControls bands labels={{
		name: t('settings.equalizer.label'), hint: `${t('settings.equalizer.hint')} ${here}`,
		preset: t('settings.equalizer.preset'), reset: t('settings.equalizer.reset')
	}} />
</div>

<div class="nt-row">
	<div>
		<label for={speedId}>{t('settings.speed.label')}</label>
		<p>{t('settings.speed.hint')} {here}</p>
	</div>
	<select id={speedId} class="speed" data-testid="settings-playback-speed" value={String(speed)} onchange={(event) => chooseSpeed(event.currentTarget.value)}>
		{#if !presets.includes(speed)}<option value={String(speed)}>{speed}x</option>{/if}
		{#each presets as preset (preset)}<option value={String(preset)}>{preset}x</option>{/each}
	</select>
</div>

<style>
	.nt-row label { font-weight: var(--nt-weight-strong); }
	.nt-row p { margin: var(--nt-space-px-4) 0 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.block { display: grid; justify-content: stretch; gap: var(--nt-space-px-4); }
	.nt-row select.speed.speed { flex: none; inline-size: auto; min-inline-size: 6rem; }
</style>
