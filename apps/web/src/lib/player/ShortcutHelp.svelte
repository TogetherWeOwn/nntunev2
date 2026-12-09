<script lang="ts">
	import { tick } from 'svelte';
	import Icon from '../design/Icon.svelte';
	import { chipsForKey, DEMO_SHORTCUT_ACTIONS, isMacPlatform, keysFor, SHORTCUT_GROUPS, SHORTCUTS, type ShortcutAction } from './shortcuts.js';

	let { actions = DEMO_SHORTCUT_ACTIONS, app = false, buttonClass, trigger = true, fallback }: {
		app?: boolean;
		actions?: readonly ShortcutAction[];
		buttonClass?: string;
		trigger?: boolean;
		/** Where focus goes when the control that opened the dialog can no longer take it. */
		fallback?: () => HTMLElement | null;
	} = $props();
	const headingId = $props.id();
	const mac = isMacPlatform();
	const sections = $derived(SHORTCUT_GROUPS.map((group) => ({
		group,
		rows: SHORTCUTS.filter((row) => row.group === group && actions.includes(row.action))
	})).filter((section) => section.rows.length));
	let opened = $state(false);
	let shortcutsDialogEl: HTMLDialogElement | undefined = $state();
	let button: HTMLButtonElement | undefined = $state();
	let opener: HTMLElement | null = null;

	export function isOpen(): boolean {
		return opened;
	}

	export async function open(from?: HTMLElement): Promise<void> {
		if (opened) return;
		opener = from ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
		opened = true;
		await tick();
		if (opened) shortcutsDialogEl?.showModal();
	}

	export function close(): void {
		if (!opened) return;
		shortcutsDialogEl?.close();
		opened = false;
		const usable = opener?.isConnected && !opener.matches(':disabled, [aria-disabled="true"]') ? opener : null;
		const target = usable ?? button ?? fallback?.();
		target?.focus();
		if (button && document.activeElement !== target) button.focus();
		opener = null;
	}

	// Native modality can send focus to the browser chrome at the ends of the tab order.
	function trapShortcutsTab(event: KeyboardEvent): void {
		if (event.key !== 'Tab' || event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) return;
		const root = shortcutsDialogEl;
		if (!root) return;
		const controls = [...root.querySelectorAll<HTMLElement>(
			'a[href], button:not([disabled]), input, select, textarea, [tabindex]:not([tabindex="-1"])'
		)].filter((control) => control.getClientRects().length > 0);
		const first = controls[0];
		const last = controls[controls.length - 1];
		const active = document.activeElement;
		if (!controls.length || !root.contains(active) || active === (event.shiftKey ? first : last)) {
			event.preventDefault();
			(event.shiftKey ? last : first)?.focus();
		}
	}
</script>

{#if trigger}
	<button bind:this={button} type="button" class={buttonClass} data-testid="shortcuts-button"
		aria-haspopup="dialog" onclick={(event) => void open(event.currentTarget)}>
		Keyboard shortcuts
	</button>
{/if}

{#if opened}
	<dialog bind:this={shortcutsDialogEl} data-testid="shortcuts-dialog" aria-labelledby={headingId} closedby="any"
		onkeydown={trapShortcutsTab} oncancel={(event) => { event.preventDefault(); close(); }}>
		<header>
			<h2 id={headingId}>Keyboard shortcuts</h2>
			<button type="button" class="close" data-testid="shortcuts-close" aria-label="Close" onclick={close}>
				<Icon name="x" size={18} />
			</button>
		</header>
		{#each sections as section (section.group)}
			<section aria-labelledby={`${headingId}-${section.group}`}>
				<h3 id={`${headingId}-${section.group}`}>{section.group}</h3>
				<ul>
					{#each section.rows as row (row.action)}
						<li>
							<span>{row.label}</span>
							<span class="keys">
								{#each keysFor(row, app) as combo, index (combo)}
									{#if index}<span class="or">or</span>{/if}
									<span class="chord">{#each chipsForKey(combo, mac) as chip}<kbd>{chip}</kbd>{/each}</span>
								{/each}
							</span>
						</li>
					{/each}
				</ul>
			</section>
		{/each}
	</dialog>
{/if}

<style>
	dialog {
		inline-size: min(34rem, calc(100vw - 2rem));
		max-block-size: min(40rem, calc(100dvh - 2rem));
		padding: var(--nt-space-4);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius-dialog);
		background: var(--nt-shell-elevated);
		color: var(--nt-fg);
		box-shadow: var(--nt-shadow-overlay);
		overscroll-behavior: contain;
	}
	dialog::backdrop { background: var(--nt-scrim); overflow: hidden; overscroll-behavior: contain; }
	header { display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-3); }
	h2 { margin: 0; font-size: var(--nt-text-xl); font-weight: var(--nt-weight-display); }
	h3 { margin: var(--nt-space-4) 0 var(--nt-space-1); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); color: var(--nt-fg-muted); text-transform: uppercase; letter-spacing: .06em; }
	ul { margin: 0; padding: 0; list-style: none; }
	li { display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-3); min-block-size: 2.5rem; border-block-end: 1px solid var(--nt-border); }
	li:last-child { border-block-end: 0; }
	.keys { display: inline-flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: var(--nt-space-1); }
	.chord { display: inline-flex; gap: var(--nt-space-px-4); }
	.or { color: var(--nt-fg-muted); font-size: var(--nt-text-xs); }
	kbd {
		display: inline-grid;
		place-items: center;
		min-inline-size: 1.75rem;
		min-block-size: 1.75rem;
		padding-inline: var(--nt-space-2);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius-sm);
		background: var(--nt-shell-hover);
		font: var(--nt-weight-strong) var(--nt-text-sm) / 1 var(--nt-font);
	}
	.close {
		display: inline-grid;
		place-items: center;
		inline-size: var(--nt-control);
		block-size: var(--nt-control);
		padding: 0;
		border: 0;
		border-radius: var(--nt-radius-pill);
		background: transparent;
		color: var(--nt-fg-muted);
		cursor: pointer;
	}
	.close:hover { background: var(--nt-surface-hover); color: var(--nt-fg); }
	.close:focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
	@media (pointer: coarse) { .close { inline-size: var(--nt-target-coarse); block-size: var(--nt-target-coarse); } }
</style>
