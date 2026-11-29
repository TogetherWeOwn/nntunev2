<script lang="ts">
	import Icon from '../design/Icon.svelte';
	interface Props {
		volume: number;
		muted: boolean;
		restricted?: boolean;
		compact?: boolean;
		part?: 'controls' | 'status' | 'both';
		ready: boolean;
		/** Takes a 0–1 volume and returns the volume the owner observed. */
		onvolumeinput: (volume: number) => number;
		ontogglemute: () => void;
	}

	let { volume, muted, restricted = false, compact = false, part = 'both', ready, onvolumeinput, ontogglemute }: Props = $props();
	const volumeId = $props.id();

	function handleInput(event: Event & { currentTarget: HTMLInputElement }): void {
		const input = event.currentTarget;
		const observed = onvolumeinput(Number(input.value) / 100);
		// Rejected writes can leave the prop unchanged but the native thumb moved.
		input.value = String(observed * 100);
	}
</script>

{#if part !== 'status'}
	<div class="nt-sound" class:compact>
		<label for={volumeId}>
			<span class:nt-visually-hidden={compact}>Volume {Math.round(volume * 100)}%</span>
			<input
				id={volumeId}
				type="range"
				class:nt-player-range={compact}
				style:--nt-range-fill={`${volume * 100}%`}
				min="0"
				max="100"
				value={volume * 100}
				disabled={!ready || restricted}
				oninput={handleInput}
			/>
		</label>
		<button type="button" class:nt-player-icon={compact} aria-label="Mute" title={muted ? 'Unmute' : 'Mute'}
			aria-pressed={muted} onclick={ontogglemute}>
			{#if compact}<Icon name={muted ? 'volume-x' : 'volume-2'} size={17} />{:else}Mute{/if}
		</button>
	</div>
{/if}
{#if part !== 'controls'}<p role="status" hidden={!restricted}>Use system volume controls.</p>{/if}

<style>
	.nt-sound.compact { flex-direction: row-reverse; flex-wrap: nowrap; gap: .3rem; margin: 0; }
	.compact input { display: block; inline-size: clamp(3rem, 6vw, 6rem); }
	@media (max-width: 799px) { .compact input { inline-size: 8rem; } }

	@media (pointer: coarse) {
		.nt-sound :is(input, button) {
			min-block-size: 44px;
			min-inline-size: 44px;
		}
		.nt-sound input {
			vertical-align: middle;
		}
	}
</style>
