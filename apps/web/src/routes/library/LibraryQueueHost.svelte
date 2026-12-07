<script lang="ts">
	import { onMount, tick, type Snippet } from 'svelte';
	import { shellQueue } from '#lib/shell/queue-panel.svelte.js';
	import { readRightPanel, setRightPanel } from '#lib/shell/right-panel.js';
	import Icon from '#lib/design/Icon.svelte';

	let { children, available, density, dismissMenu, overview, overviewToggle }: {
		children: Snippet; available: boolean; density: string; dismissMenu: () => HTMLElement | undefined;
		overview?: Snippet; overviewToggle?: HTMLButtonElement;
	} = $props();

	let wide = $state(false);
	let expanded = $state(false);
	let toggle: HTMLButtonElement;
	let closeButton: HTMLButtonElement;
	let panel: HTMLDivElement;
	let inline: HTMLDivElement;
	let projection: HTMLDivElement;
	let fit: HTMLSpanElement;
	let autoOpened = false;

	// Move the route-owned subtree as a unit: re-rendering the snippet in a
	// second host would reset queue selection, confirmation and copy feedback.
	function receive(node: HTMLDivElement) {
		const content = projection;
		const fallback = inline;
		node.append(content);
		return {
			destroy() {
				if (content.parentElement === node && fallback.isConnected) fallback.append(content);
			}
		};
	}

	function releaseSlot(): void {
		if (readRightPanel() === queuePanel) setRightPanel(null);
	}

	function close(restoreToggle: boolean): void {
		const active = document.activeElement;
		const focusInPanel = panel?.contains(active);
		const invoker = dismissMenu();
		// Moving the subtree closes native popovers; recover to the menu trigger.
		const target = active?.closest('[popover]') ? invoker : active;
		if (projection.parentElement !== inline) inline.append(projection);
		expanded = false;
		releaseSlot();
		shellQueue.open = false;
		if (restoreToggle) (overviewToggle ?? toggle).focus();
		else if (focusInPanel || active === toggle) {
			if (target instanceof HTMLElement && projection.contains(target)) target.focus();
			if (!projection.contains(document.activeElement)) projection.focus();
	}
	}

	$effect(() => {
		if (overview && wide && available && !autoOpened && !readRightPanel()) {
			autoOpened = true;
			void togglePanel(false);
		}
		if (!available && expanded) {
			expanded = false;
			releaseSlot();
			shellQueue.open = false;
		}
	});

	// The player bar's Queue button drives the same panel through the shell state.
	let wasOpen = false;
	$effect(() => {
		const want = shellQueue.open;
		const ready = wide && available;
		void tick().then(() => {
			if (want && ready && !expanded) void togglePanel(false);
			else if (!want && wasOpen && expanded) close(false);
			wasOpen = want;
		});
	});

	export async function togglePanel(moveFocus = true): Promise<void> {
		if (expanded) return close(true);
		if (!available || readRightPanel()) return;
		if (!wide) return projection.focus();
		if (moveFocus) shellQueue.open = true;
		expanded = true;
		setRightPanel(queuePanel);
		await tick();
		if (!expanded || readRightPanel() !== queuePanel) return;
		if (closeButton?.isConnected) { if (moveFocus) closeButton.focus(); }
		else close(false);
	}

	function escape(event: KeyboardEvent): void {
		if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing || event.repeat || !expanded) return;
		if (!(event.target instanceof Node) || !panel?.contains(event.target)) return;
		event.preventDefault();
		close(true);
	}

	onMount(() => {
		shellQueue.hosted = true;
		const sizing = new ResizeObserver(() => {
			wide = fit.offsetWidth > 0;
			if (!wide && (expanded || document.activeElement === toggle)) close(false);
		});
		sizing.observe(fit);
		return () => {
			sizing.disconnect();
			releaseSlot();
			shellQueue.hosted = false;
		};
	});
</script>

<svelte:window onkeydown={escape} />

<span class="queue-fit" bind:this={fit}></span>
<button
	type="button"
	class="nt-button"
	hidden={!!overview || !wide || !available}
	bind:this={toggle}
	aria-expanded={expanded}
	aria-controls={expanded ? 'library-queue-panel' : undefined}
	onclick={() => void togglePanel()}
>
	Queue in side panel
</button>
<div bind:this={inline}>
	<div class="nt-library-queue" data-density={density} bind:this={projection} tabindex="-1">
		{@render children()}
	</div>
</div>

{#snippet queuePanel()}
	<div id="library-queue-panel" class:overview bind:this={panel}>
		<button type="button" class="nt-button" bind:this={closeButton} aria-label="Close queue panel" onclick={() => close(true)}>
			{#if overview}<Icon name="x" size={17} />{:else}Close queue panel{/if}
		</button>
		{#if overview}
			{@render overview()}
			<details><summary>Manage queue</summary><div use:receive></div></details>
		{:else}<div use:receive></div>{/if}
	</div>
{/snippet}

<style>
	/* Reserve 12rem for navigation, 19rem for queue and 19rem for Library. */
	.queue-fit { position: absolute; inline-size: 0; visibility: hidden; }
	@container shell (min-width: max(800px, 50rem)) {
		.queue-fit { inline-size: 1px; }
	}
	.nt-button[hidden] { display: none; }
	#library-queue-panel { overflow-wrap: anywhere; }
	.overview > button { float: inline-end; padding: .3rem; background: transparent; color: var(--nt-fg-muted); border: 0; }
	.overview > details { margin-block-start: .7rem; font-size: .79rem; }
	:global(.nt-right-panel:has(#library-queue-panel.overview)) { inline-size: 17rem; }
	#library-queue-panel :global(.queue-selection label),
	#library-queue-panel :global(.queue-selection select) { max-inline-size: 100%; }
</style>
