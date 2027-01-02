<script lang="ts">
	import { dismissToast, type Toast } from '#lib/shell/toasts.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';

	let { toasts, bare = false }: { toasts: readonly Toast[]; bare?: boolean } = $props();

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

{#snippet items()}
	{#each toasts as toast (toast.id)}
		<div {@attach (node) => node.scrollIntoView({ block: 'nearest' })} class="nt-toast" data-testid="toast">
			{#if toast.message}<span role={toast.alert ? 'alert' : undefined}>{toast.message}</span>{/if}
			{#if toast.requestId}<ErrorReference reference={toast.requestId} />{/if}
			{#if toast.action}
				<button type="button" onclick={() => onToastAction(toast)}>{toast.action.label}</button>
			{/if}
		</div>
	{/each}
{/snippet}

{#if bare}
	{@render items()}
{:else}
	<div {@attach measureStack} class="nt-toasts" role="status" aria-live="polite">
		{@render items()}
	</div>
{/if}
