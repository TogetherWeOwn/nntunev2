<script lang="ts">
	import {
		EQ_BANDS_HZ, EQ_MAX_DB, EQ_PRESETS, playbackPrefs, type EqGains, type EqPresetId
	} from '../player/playbackPrefs.js';
	import Switch from './Switch.svelte';
	import SwitchRow from './SwitchRow.svelte';

	type Labels = { name: string; hint: string; preset: string; reset: string };
	let { bands = false, labels = { name: 'Equalizer', hint: '', preset: 'Preset', reset: 'Reset' } }: { bands?: boolean; labels?: Labels } = $props();
	const id = $props.id();
	const eq = $derived($playbackPrefs.eq);
	const hz = (value: number) => (value >= 1000 ? `${value / 1000} kHz` : `${value} Hz`);
	const db = (value: number) => `${value > 0 ? '+' : ''}${value} dB`;

	function setPreset(preset: EqPresetId | 'custom'): void {
		playbackPrefs.update((prefs) => ({
			...prefs,
			eq: { ...prefs.eq, preset, gains: preset === 'custom' ? prefs.eq.gains : EQ_PRESETS[preset].gains }
		}));
	}
	function setBand(index: number, value: number): void {
		playbackPrefs.update((prefs) => ({
			...prefs,
			eq: { ...prefs.eq, preset: 'custom', gains: prefs.eq.gains.map((gain, band) => (band === index ? value : gain)) as unknown as EqGains }
		}));
	}
</script>

<div class="eq">
	{#if bands}
		<SwitchRow id="{id}-switch" label={labels.name} hint={labels.hint} checked={eq.enabled}
			onclick={() => playbackPrefs.update((prefs) => ({ ...prefs, eq: { ...prefs.eq, enabled: !prefs.eq.enabled } }))} />
	{:else}
		<div class="row">
			<span id="{id}-label" class="name">{labels.name}</span>
			<Switch labelledby="{id}-label" checked={eq.enabled} testid="equalizer-switch"
				onchange={(enabled) => playbackPrefs.update((prefs) => ({ ...prefs, eq: { ...prefs.eq, enabled } }))} />
		</div>
	{/if}
	<div class="row">
		<label for="{id}-preset">{labels.preset}</label>
		<select id="{id}-preset" value={eq.preset} disabled={!eq.enabled} onchange={(event) => setPreset(event.currentTarget.value as EqPresetId | 'custom')}>
			{#each Object.entries(EQ_PRESETS) as [key, preset] (key)}
				<option value={key}>{preset.label}</option>
			{/each}
			<option value="custom">Custom</option>
		</select>
	</div>
	{#if bands}
		<ul class="bands" aria-label="Equalizer bands">
			{#each EQ_BANDS_HZ as band, index (band)}
				<li>
					<label for="{id}-band-{index}">{hz(band)}</label>
					<input id="{id}-band-{index}" type="range" class="nt-player-range range" min={-EQ_MAX_DB} max={EQ_MAX_DB} step="1"
						value={eq.gains[index]} disabled={!eq.enabled}
						style:--nt-range-fill={`${((eq.gains[index] + EQ_MAX_DB) / (2 * EQ_MAX_DB)) * 100}%`}
						aria-valuetext={db(eq.gains[index])} oninput={(event) => setBand(index, event.currentTarget.valueAsNumber)} />
					<output for="{id}-band-{index}">{db(eq.gains[index])}</output>
				</li>
			{/each}
		</ul>
		<button type="button" class="nt-button nt-button--ghost reset" disabled={!eq.enabled} onclick={() => setPreset('flat')}>{labels.reset}</button>
	{/if}
</div>

<style>
	.eq { display: grid; gap: var(--nt-space-3); }
	.row { display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-3); }
	.name, label { font-weight: var(--nt-weight-strong); }
	select {
		min-block-size: 2.75rem;
		max-inline-size: 60%;
		padding: var(--nt-space-2);
		border: 1px solid var(--nt-border);
		border-radius: 0.6rem;
		background: var(--nt-surface-pane);
		color: var(--nt-fg);
		font: inherit;
	}
	select:disabled { opacity: .6; }
	.bands { display: grid; gap: var(--nt-space-1); margin: 0; padding: 0; list-style: none; }
	.bands li { display: grid; grid-template-columns: 4.5rem minmax(0, 1fr) 4rem; align-items: center; gap: var(--nt-space-3); }
	.bands label { font-weight: var(--nt-weight-body); color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.bands output { text-align: end; font-size: var(--nt-text-sm); font-variant-numeric: tabular-nums; color: var(--nt-fg-muted); }
	.bands input.range.range { min-inline-size: 0; min-block-size: 1.75rem; padding: 0; border: 0; background: transparent; }
	.bands input:disabled { opacity: .5; }
	.reset { justify-self: start; }
	:is(select, input):focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
	@media (pointer: coarse) { .bands input { min-block-size: var(--nt-target-coarse); } }
</style>
