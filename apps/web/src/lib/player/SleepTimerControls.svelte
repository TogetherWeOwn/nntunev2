<script lang="ts">
	import type { SleepTimerMode } from './sleepTimer.js';
	let { armed, remaining, announcement, start, cancel, collapsible = false }: {
		armed: boolean;
		remaining: string;
		announcement: string;
		start: (mode: SleepTimerMode, message: string) => void;
		cancel: () => void;
		collapsible?: boolean;
	} = $props();
	const id = $props.id();
	type Field = 'minutes' | 'tracks';
	const errors = $state({ minutes: '', tracks: '' });
	const presets = [5, 10, 15, 30, 45, 60] as const;
	let chosen = $state('');
	const active = $derived(armed ? chosen : 'off');
	function clearErrors(): void { errors.minutes = errors.tracks = ''; }
	function arm(mode: SleepTimerMode, message: string, key = 'custom'): void {
		clearErrors();
		chosen = key;
		start(mode, message);
	}
	function submit(field: Field, raw: string): void {
		const count = Number(raw);
		const plural = count === 1 ? '' : 's';
		if (field === 'minutes') {
			const ms = count * 60_000;
			if (!Number.isFinite(ms) || ms <= 0) errors.minutes = 'Enter a positive finite number of minutes.';
			else arm({ kind: 'duration', ms }, `Sleep in ${raw} minute${plural}`);
		} else if (!Number.isInteger(count) || count < 1) errors.tracks = 'Enter a whole positive integer count of tracks.';
		else arm({ kind: 'stop-after-tracks', count }, `Sleep after ${count} track${plural}`);
	}
</script>

{#snippet entry(field: Field, label: string, value: number, action: string, button: string)}
	{@const errorId = errors[field] ? `${id}-${field}-error` : undefined}
	<form class="sleep-row" novalidate onsubmit={(event) => {
		event.preventDefault();
		submit(field, String(new FormData(event.currentTarget).get(field) ?? '').trim());
	}}>
		<label for={`${id}-${field}`}>{label}</label>
		<input id={`${id}-${field}`} name={field} type="number" min="1" {value} data-testid={`sleep-timer-${field}`}
			aria-invalid={errorId ? 'true' : undefined} aria-describedby={errorId} aria-errormessage={errorId} />
		<button class="nt-button nt-button--ghost" type="submit" data-testid={`sleep-timer-set-${action}`}>{button}</button>
		{#if errorId}<p id={errorId} class="sleep-error" role="alert">{errors[field]}</p>{/if}
	</form>
{/snippet}
{#snippet controls()}
	<div class="presets" role="group" aria-label="Sleep after">
		<button class="chip" type="button" data-testid="sleep-timer-cancel" aria-pressed={active === 'off'}
			disabled={!armed} onclick={() => { clearErrors(); cancel(); }}>Off</button>
		{#each presets as minutes (minutes)}
			<button class="chip" type="button" data-testid={`sleep-timer-preset-${minutes}`} aria-pressed={active === String(minutes)}
				onclick={() => arm({ kind: 'duration', ms: minutes * 60_000 }, `Sleep in ${minutes} minutes`, String(minutes))}>{minutes === 60 ? '1 hour' : `${minutes} min`}</button>
		{/each}
		<button class="chip" type="button" data-testid="sleep-timer-set-end-of-track" aria-pressed={active === 'end'}
			onclick={() => arm({ kind: 'end-of-track' }, 'Sleep at end of track', 'end')}>End of track</button>
	</div>
	{@render entry('minutes', 'Sleep timer (minutes)', 15, 'duration', 'Sleep after duration')}
	{@render entry('tracks', 'Stop after tracks', 2, 'stop-after', 'Sleep after N tracks')}
	<p class="note">Duration timers use wall-clock time and continue while paused.</p>
{/snippet}

{#if collapsible}
	<details>
		<summary>Sleep timer</summary>
		{@render controls()}
	</details>
{:else}
	{@render controls()}
{/if}
{#if armed && remaining}<p data-testid="sleep-timer-remaining">{remaining}</p>{/if}
<p data-testid="sleep-timer-status" aria-live="polite">{announcement}</p>

<style>
	summary { min-block-size: var(--nt-control); align-content: center; cursor: pointer; }
	.sleep-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--nt-space-2);
	}
	button, input { min-height: 2.75rem; }
	input {
		flex: 0 1 8rem;
		min-width: 0; max-width: 100%;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}
	.presets { display: flex; flex-wrap: wrap; gap: var(--nt-space-2); margin-block-end: var(--nt-space-2); }
	.chip.chip {
		min-block-size: 2.75rem;
		padding: 0 var(--nt-space-3);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius-pill);
		background: transparent;
		color: var(--nt-fg);
		font: var(--nt-weight-strong) var(--nt-text-sm) / 1 var(--nt-font);
		cursor: pointer;
	}
	.chip.chip:hover:enabled { background: var(--nt-surface-hover); }
	.chip.chip[aria-pressed='true'] { border-color: var(--nt-accent); background: var(--nt-accent-tint); color: var(--nt-fg); }
	.chip.chip:disabled { cursor: default; }
	.chip.chip:disabled:not([aria-pressed='true']) { opacity: .5; }
	.chip:focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
	.note { margin-block: var(--nt-space-2) 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.sleep-error {
		flex-basis: 100%;
		margin: 0;
		color: var(--nt-bad);
		overflow-wrap: anywhere;
	}
</style>
