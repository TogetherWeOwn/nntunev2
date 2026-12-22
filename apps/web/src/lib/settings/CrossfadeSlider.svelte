<script lang="ts">
	import { CROSSFADE_MAX_SECONDS, playbackPrefs } from '../player/playbackPrefs.js';

	let { label = 'Crossfade songs', off = 'Off' }: { label?: string; off?: string } = $props();
	const id = $props.id();
	const seconds = $derived($playbackPrefs.crossfadeSeconds);
	const text = $derived(seconds === 0 ? off : `${seconds} s`);
</script>

<div class="field">
	<label for={id}>{label}</label>
	<div class="control">
		<input {id} type="range" class="nt-player-range range" min="0" max={CROSSFADE_MAX_SECONDS} step="1"
			value={seconds} style:--nt-range-fill={`${(seconds / CROSSFADE_MAX_SECONDS) * 100}%`}
			aria-valuetext={seconds === 0 ? off : `${seconds} s`}
			oninput={(event) => playbackPrefs.update((prefs) => ({ ...prefs, crossfadeSeconds: event.currentTarget.valueAsNumber }))} />
		<output for={id}>{text}</output>
	</div>
</div>

<style>
	.field { display: grid; gap: var(--nt-space-px-4); }
	label { font-weight: var(--nt-weight-strong); }
	.control { display: flex; align-items: center; gap: var(--nt-space-3); }
	input.range.range { flex: 1; min-inline-size: 0; min-block-size: 1.75rem; padding: 0; border: 0; background: transparent; }
	output { min-inline-size: 3rem; text-align: end; color: var(--nt-fg-muted); font-variant-numeric: tabular-nums; }
	input:focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
	@media (pointer: coarse) { input { min-block-size: var(--nt-target-coarse); } }
</style>
