<script lang="ts">
	import { dismissToast, type Toast } from '#lib/shell/toasts.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';

	let { toasts }: { toasts: Toast[] } = $props();

	function measureStack(stack: HTMLElement) {
		const style = document.documentElement.style;
		const observer = new ResizeObserver(() => style.setProperty('--nt-toasts-h', `${stack.clientHeight}px`));
		observer.observe(stack);
		return () => {
			observer.disconnect();
			style.removeProperty('--nt-toasts-h');
		};
	}

	function onToastAction(toast: Toast): void {
		toast.action?.run();
		dismissToast(toast.id);
	}
</script>

<div {@attach measureStack} class="nt-toasts" role="status" aria-live="polite">
	{#each toasts as toast (toast.id)}
		<div {@attach (node) => node.scrollIntoView({ block: 'nearest' })} class="nt-toast" data-testid="toast">
			{#if toast.message}<span>{toast.message}</span>{/if}
			{#if toast.requestId}<ErrorReference reference={toast.requestId} />{/if}
			{#if toast.action}
				<button type="button" onclick={() => onToastAction(toast)}>{toast.action.label}</button>
			{/if}
		</div>
	{/each}
</div>

<style>
	.nt-toasts {
		position: fixed;
		inset-inline-end: var(--nt-space-3);
		bottom: calc(var(--nt-tabbar-h) + var(--nt-active-player-h, 0px) + var(--nt-space-3));
		z-index: var(--nt-z-toast);
		display: flex;
		flex-direction: column;
		gap: var(--nt-space-2);
		max-width: min(24rem, calc(100vw - 2 * var(--nt-space-3)));
	}

	:global(body:has(.duration.ask .failure)) .nt-toasts {
		max-block-size: 35dvh;
		overflow-y: auto;
	}

	.nt-toast {
		display: flex;
		align-items: center;
		gap: var(--nt-space-2) var(--nt-space-3);
		padding: var(--nt-space-2) var(--nt-space-3);
		box-shadow: var(--nt-shadow-overlay);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
		background: var(--nt-bg-raised);
		color: var(--nt-fg);
	}

	.nt-toast button {
		padding: var(--nt-space-1) var(--nt-space-2);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
		background: var(--nt-bg);
		color: var(--nt-fg);
		white-space: nowrap;
	}
</style>
