<script lang="ts">
	import { onDestroy, tick, untrack } from 'svelte';
	import {
		formatCountdown,
		trackPaywallShown,
		type PaywallModel,
		type TrackFn
	} from './planLimit.js';

	interface Props {
		model: PaywallModel;
		onclose: (retry?: () => void, navigating?: boolean) => void;
		track?: TrackFn;
	}

	let { model, onclose, track }: Props = $props();

	let dialog: HTMLDialogElement | undefined = $state();
	let fallback: HTMLElement | undefined = $state();
	const view = import('./PaywallDialog.svelte');

	// svelte-ignore state_referenced_locally
	let remaining = $state<number | null>(model.retryAfterSeconds);
	// svelte-ignore state_referenced_locally
	let deadline = $state<number | null>(
		model.retryAfterSeconds === null ? null : Date.now() + model.retryAfterSeconds * 1000
	);

	const shownModels = new WeakSet<PaywallModel>();
	const readyModels = new WeakSet<PaywallModel>();
	let hasShownModel = false;
	let announcement = $state('');
	let announcementVersion = 0;
	let closing = false;
	let retryAction: (() => void) | undefined;
	let navigating = false;

	async function announce(text: string) {
		const version = ++announcementVersion;
		// Empty first so equal-text replacement responses are still delivered.
		announcement = '';
		await tick();
		if (version === announcementVersion && !closing) announcement = text;
	}

	onDestroy(() => { announcementVersion += 1; });

	$effect(() => {
		const current = model;
		const seconds = current.retryAfterSeconds;
		remaining = seconds;
		deadline = seconds === null ? null : Date.now() + seconds * 1000;
	});

	$effect(() => {
		if (!dialog && !fallback) return;
		const current = model;
		const seconds = current.retryAfterSeconds;
		if (!shownModels.has(current)) {
			shownModels.add(current);
			untrack(() => trackPaywallShown(track ?? defaultTrack, current));
			if (hasShownModel && seconds !== 0) {
				void announce(`${current.headline}.${seconds === null ? '' : ` ${formatCountdown(seconds)}`}`);
			}
			hasShownModel = true;
		}
	});

	$effect(() => {
		if (dialog && model.kind === 'retryable' && remaining === 0 && !readyModels.has(model)) {
			readyModels.add(model);
			void announce(formatCountdown(0));
		}
	});

	const countdownText = $derived(
		remaining === null ? model.countdownText : formatCountdown(remaining)
	);

	const defaultTrack: TrackFn = (name, props) => {
		window.dispatchEvent(new CustomEvent(name, { detail: props }));
	};

	$effect(() => {
		if (dialog && !dialog.open && !closing) dialog.showModal();
	});

	$effect(() => {
		const currentDeadline = deadline;
		if (currentDeadline === null) return;
		const initial: number | null = untrack(() => remaining);
		if (initial === null || initial <= 0) return;
		const timer = setInterval(() => {
			const left = Math.max(0, Math.ceil((currentDeadline - Date.now()) / 1000));
			remaining = left;
			if (left <= 0) clearInterval(timer);
		}, 1000);
		return () => clearInterval(timer);
	});

	function close() {
		if (closing) return;
		closing = true;
		announcementVersion += 1;
		dialog?.close();
	}

	function upgrade(event: MouseEvent) {
		if (model.ctaHref && !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey) {
			navigating = new URL(model.ctaHref, window.location.href).href !== window.location.href;
			if (!navigating) event.preventDefault();
		}
		close();
	}

	function retry() {
		retryAction = model.retry;
		close();
	}

	function backdrop(event: MouseEvent) {
		if (event.target !== dialog || !dialog) return;
		const bounds = dialog.getBoundingClientRect();
		if (event.clientX < bounds.left || event.clientX > bounds.right
			|| event.clientY < bounds.top || event.clientY > bounds.bottom) close();
	}

	// Native showModal trapping stutters in Chromium: Tab from the last
	// control lands on <body> once before wrapping back in (verified with
	// and without the app-shell nav in the DOM). Wrap explicitly at the
	// boundaries so keyboard focus never leaves the open dialog.
	function wrapTab(event: KeyboardEvent) {
		if (event.key !== 'Tab' || !dialog) return;
		const controls = [...dialog.querySelectorAll<HTMLElement>('a[href], button:not(:disabled)')]
			.filter((control) => control.getClientRects().length > 0);
		if (controls.length === 0) return;
		const first = controls[0];
		const last = controls[controls.length - 1];
		if (event.shiftKey && document.activeElement === first) {
			event.preventDefault();
			last.focus();
		} else if (!event.shiftKey && document.activeElement === last) {
			event.preventDefault();
			first.focus();
		}
	}

	function closed() {
		closing = true;
		announcementVersion += 1;
		onclose(retryAction, navigating);
	}
</script>

{#await view then { default: PaywallDialog }}
	<PaywallDialog bind:dialog {model} {countdownText} {remaining} {announcement}
		onclose={closed} oncancel={(event) => { event.preventDefault(); close(); }}
		onclick={backdrop} onkeydown={wrapTab} {upgrade} {retry} {close} />
{:catch}
	<section class="nt-wrap" bind:this={fallback}>
		<p role="alert">{model.headline}. {model.detail}</p>
		{#if model.ctaHref}
			<a class="nt-button" href={model.ctaHref} onclick={(event) => { upgrade(event); closed(); }}>
				{model.ctaLabel ?? 'Upgrade your plan'}
			</a>
		{/if}
		{#if model.kind === 'retryable'}
			<button class="nt-button nt-button--ghost" type="button" disabled={remaining !== null && remaining > 0}
				onclick={() => { retry(); closed(); }}>Retry</button>
		{/if}
		<button class="nt-button nt-button--ghost" type="button" onclick={closed}>Not now</button>
	</section>
{/await}
