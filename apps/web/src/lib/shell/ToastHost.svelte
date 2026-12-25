<script lang="ts">
	import { dismissToast, type Toast } from '#lib/shell/toasts.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';

	let { toasts, bare = false }: { toasts: Toast[]; bare?: boolean } = $props();

	function onToastAction(toast: Toast): void {
		toast.action?.run();
		dismissToast(toast.id);
	}
</script>

{#snippet items()}
	{#each toasts as toast (toast.id)}
		<div class="nt-toast" data-testid="toast">
			{#if toast.message}<span>{toast.message}</span>{/if}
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
	<div class="nt-toasts" role="status" aria-live="polite">
		{@render items()}
	</div>
{/if}
