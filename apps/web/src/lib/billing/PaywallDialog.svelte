<script lang="ts">
	import type { PaywallModel } from './planLimit.js';

	let { dialog = $bindable(), model, countdownText, remaining, announcement, onclose, oncancel,
		onclick, onkeydown, upgrade, retry, close }: {
		dialog?: HTMLDialogElement;
		model: PaywallModel;
		countdownText: string | null;
		remaining: number | null;
		announcement: string;
		onclose: () => void;
		oncancel: (event: Event) => void;
		onclick: (event: MouseEvent) => void;
		onkeydown: (event: KeyboardEvent) => void;
		upgrade: (event: MouseEvent) => void;
		retry: () => void;
		close: () => void;
	} = $props();
</script>

<dialog
	bind:this={dialog}
	class="paywall"
	data-testid="plan-limit-notice"
	aria-labelledby="paywall-headline"
	aria-describedby="paywall-detail"
	{onclose}
	{oncancel}
	{onclick}
	{onkeydown}
>
	<h2 id="paywall-headline">{model.headline}</h2>
	<p id="paywall-detail">{model.detail}</p>

	{#if model.kind === 'retryable' && countdownText}
		<!-- role="timer" (not aria-live): a per-second announcement would spam SR users. -->
		<p class="paywall-countdown" role="timer" data-testid="paywall-countdown">{countdownText}</p>
	{/if}

	<p class="paywall-announcement" role="status" aria-live="polite" aria-atomic="true">{announcement}</p>

	<div class="paywall-actions">
		{#if model.ctaHref}
			<a class="nt-button" href={model.ctaHref} onclick={upgrade}>{model.ctaLabel ?? 'Upgrade your plan'}</a>
		{/if}
		{#if model.kind === 'retryable'}
			<button type="button" class="nt-button nt-button--ghost" onclick={retry}
				disabled={remaining !== null && remaining > 0}>Retry</button>
		{/if}
		<button type="button" class="nt-button nt-button--ghost" onclick={close}>Not now</button>
	</div>
</dialog>

<style>
	.paywall {
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
		background: var(--nt-bg-raised);
		color: var(--nt-fg);
		max-width: min(28rem, calc(100vw - 2 * var(--nt-space-3)));
		padding: var(--nt-space-4);
	}

	.paywall::backdrop {
		background: rgb(0 0 0 / 0.55);
		overflow: hidden;
		overscroll-behavior: contain;
	}

	.paywall:modal {
		overscroll-behavior: contain;
	}

	.paywall h2 {
		margin: 0 0 var(--nt-space-2);
		font-size: 1.25rem;
		line-height: 1.3;
	}

	.paywall p {
		margin: 0 0 var(--nt-space-3);
		color: var(--nt-fg-muted);
	}

	.paywall-countdown {
		font-weight: 600;
		color: var(--nt-fg);
		font-variant-numeric: tabular-nums;
	}

	.paywall-announcement {
		position: absolute;
		width: 1px;
		height: 1px;
		padding: 0;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
	}

	.paywall-actions button:disabled {
		opacity: 0.6;
		cursor: not-allowed;
	}

	.paywall-actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--nt-space-2);
	}
</style>
