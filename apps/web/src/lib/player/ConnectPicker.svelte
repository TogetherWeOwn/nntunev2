<script lang="ts">
	import DeviceIcon from './DeviceIcon.svelte';
	import { getAppPlayer } from './appPlayerContext.js';
	import { isPlaying } from './devices.js';

	// `bar` is the copy in the Listening on bar, for widths where the player bar hides its tools.
	let { bar = false }: { bar?: boolean } = $props();
	const { connect } = getAppPlayer();
	const id = (name: string) => (bar ? `${name}-bar` : name);
	const panelId = $props.id();
	let panel = $state<HTMLElement>();
	let open = $state(false);

	function toggled(event: Event & { newState?: string }): void {
		open = event.newState === 'open';
		if (!open) return;
		connect.refresh();
		panel?.querySelector<HTMLElement>('button')?.focus();
	}

	function choose(action: () => unknown): void {
		panel?.hidePopover();
		void action();
	}
</script>

{#if connect.available}
	<button class={bar ? 'bar-trigger' : 'nt-player-icon'} class:active={!bar && (open || (connect.remote && !connect.playing))} type="button"
		popovertarget={panelId} aria-haspopup="dialog" aria-expanded={open}
		aria-label="Connect to a device" title="Connect to a device" data-testid={id('connect-trigger')}>
		<DeviceIcon size={18} />
	</button>
	<div bind:this={panel} id={panelId} popover="auto" class="connect" role="dialog" aria-label="Connect to a device"
		data-testid={id('connect-picker')} ontoggle={toggled}>
		<h2>Connect to a device</h2>
		{#if connect.moving}<p class="moving" role="status">Moving playback…</p>{/if}
		<ul aria-busy={connect.moving}>
			<li>
				<button type="button" class="row" class:on={connect.playing} disabled={connect.moving} aria-current={connect.playing ? 'true' : undefined}
					data-testid={id('connect-current')} onclick={() => choose(() => !connect.playing && connect.playHereFromRemote())}>
					<DeviceIcon kind={connect.kind} size={22} />
					<span class="text"><strong>Current device</strong><small>{connect.label}</small></span>
					<span class="status">{connect.playing ? 'Playing' : 'Idle'}</span>
				</button>
			</li>
			{#each connect.others as device (device.device_id)}
				{@const on = device.device_id === connect.activeId}
				<li>
					<button type="button" class="row" class:on disabled={connect.moving} aria-current={on ? 'true' : undefined} data-testid={id('connect-device')}
						onclick={() => choose(() => connect.transferTo(device))}>
						<DeviceIcon kind={device.kind} size={22} />
						<span class="text"><strong>{device.label}</strong></span>
						<span class="status">{isPlaying(device) ? 'Playing' : 'Idle'}</span>
					</button>
				</li>
			{/each}
		</ul>
		{#if !connect.others.length}
			<div class="empty">
				<DeviceIcon size={32} />
				<strong>No other devices</strong>
				<p>Open NNTune on your phone or in another tab and it will show up here.</p>
			</div>
		{/if}
	</div>
{/if}

<style>
	.connect {
		position: fixed;
		inset: auto var(--nt-space-3) calc(var(--nt-tabbar-h) + var(--nt-active-player-h, var(--nt-player-h)) + var(--nt-space-2)) auto;
		margin: 0;
		inline-size: min(22rem, calc(100vw - 2 * var(--nt-space-3)));
		max-block-size: min(28rem, 70dvh);
		overflow-y: auto;
		padding: var(--nt-space-2);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius-pane);
		background: var(--nt-shell-elevated);
		color: var(--nt-fg);
		box-shadow: var(--nt-shadow-overlay);
	}
	.bar-trigger { display: none; }
	h2 { margin: 0; padding: var(--nt-space-2); font-size: 1rem; font-weight: 800; }
	ul { margin: 0; padding: 0; list-style: none; }
	.row {
		display: flex;
		align-items: center;
		gap: var(--nt-space-2);
		inline-size: 100%;
		min-block-size: 3rem;
		padding: var(--nt-space-2);
		border: 0;
		border-radius: var(--nt-radius-md);
		background: transparent;
		color: var(--nt-fg);
		font: inherit;
		text-align: start;
		cursor: pointer;
	}
	.row:hover:enabled { background: var(--nt-shell-hover); }
	.row:disabled { cursor: default; opacity: 0.6; }
	.moving { margin: 0; padding: 0 var(--nt-space-2) var(--nt-space-2); font-size: 0.8125rem; color: var(--nt-fg-muted); }
	.row.on { background: var(--nt-accent-tint); color: var(--nt-accent); }
	.text { display: grid; flex: 1; min-inline-size: 0; }
	.text strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 700; }
	.text small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--nt-fg-muted); }
	.row.on small { color: inherit; }
	.status { font-size: 0.8125rem; color: var(--nt-fg-muted); }
	.row.on .status { color: inherit; }
	.empty { display: grid; justify-items: center; gap: var(--nt-space-1); padding: var(--nt-space-4) var(--nt-space-3); text-align: center; color: var(--nt-fg-muted); }
	.empty strong { color: var(--nt-fg); font-size: 1rem; }
	.empty p { margin: 0; font-size: 0.875rem; }

	@media (max-width: 799px) {
		.bar-trigger {
			display: inline-grid;
			place-items: center;
			inline-size: 2rem;
			block-size: 2rem;
			padding: 0;
			border: 0;
			border-radius: 50%;
			background: transparent;
			color: inherit;
			cursor: pointer;
		}
		.bar-trigger:hover { background: rgb(0 0 0 / 0.15); }
		.connect {
			inset: auto 0 0 0;
			inline-size: auto;
			max-block-size: 75dvh;
			padding-block-end: calc(var(--nt-space-3) + env(safe-area-inset-bottom));
			border-block-end: 0;
			border-radius: var(--nt-radius-dialog) var(--nt-radius-dialog) 0 0;
		}
		.connect::backdrop { background: rgb(0 0 0 / 0.5); }
		.row { min-block-size: 3.5rem; }
	}
</style>
