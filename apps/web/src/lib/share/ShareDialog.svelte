<script lang="ts">
	import type { AccountSession } from '../auth-fence.js';
	import { onMount, untrack } from 'svelte';
	import { latest } from '../latest.js';
	import { listener, type ListenerOwner } from '../listener/index.svelte.js';
	import { parseTimestampParam } from '../player/shareTimestamp.js';
	import { pushToast } from '../shell/toasts.js';
	import { qrMatrix, qrPngBlob, qrSvg } from './qr.js';
	import { embedCode, embedSizes, embedUrl, formatClock, shareUrl, socialLinks, type ShareTarget } from './target.js';

	let { target, origin, currentSeconds = 0, onclose, asker }: {
		target: ShareTarget;
		origin: string;
		currentSeconds?: number;
		onclose: () => void;
		asker?: AccountSession;
	} = $props();

	let dialog = $state<HTMLDialogElement>();
	let originOwner: ListenerOwner | null = null;
	let linkField = $state<HTMLInputElement>();
	let embedField = $state<HTMLTextAreaElement>();
	let accent = $state('');
	let canShare = $state(false);
	let useStart = $state(false);
	let startText = $state('0:00');
	let embedOpen = $state(false);
	let sizeId = $state('');
	let status = $state('');

	const startSeconds = $derived(useStart ? parseTimestampParam(startText) : null);
	const startInvalid = $derived(useStart && startSeconds === null);
	const url = $derived(shareUrl(origin, target, startSeconds ?? undefined));
	const text = $derived(target.subtitle ? `${target.title} · ${target.subtitle}` : target.title);
	const links = $derived(socialLinks(url, text));
	const sizes = $derived(embedSizes(target.kind));
	const size = $derived(sizes.find((option) => option.id === sizeId) ?? sizes[0]!);
	const code = $derived(embedCode(origin, target, size));
	const qr = $derived.by(() => {
		try {
			return qrSvg(qrMatrix(url), { accent, label: `QR code for ${target.title}` });
		} catch {
			return null;
		}
	});

	onMount(() => {
		originOwner = untrack(() => listener.current);
		if (originOwner && !originOwner.isCurrent()) {
			originOwner.ensureCurrent();
			onclose();
			return;
		}
		accent = getComputedStyle(dialog!).getPropertyValue('--nt-accent').trim();
		canShare = typeof navigator.share === 'function';
		if (target.kind === 'track' && currentSeconds > 0) {
			useStart = true;
			startText = formatClock(currentSeconds);
		}
		dialog!.showModal();
		const off = listener.onSwitch((reason) => {
			if (reason !== 'expired' && dialog?.open) dialog.close();
		});
		return () => {
			off();
			if (dialog?.open) dialog.close();
		};
	});

	const claim = latest();

	function stale(): boolean {
		if (!originOwner || originOwner.ensureCurrent()) return false;
		if (dialog?.open) dialog.close();
		return true;
	}

	async function copy(value: string, field: HTMLInputElement | HTMLTextAreaElement | undefined, done: string) {
		if (stale()) return;
		const isLatest = claim();
		try {
			if (typeof navigator.clipboard?.writeText !== 'function') throw new Error('No clipboard');
			await navigator.clipboard.writeText(value);
			if (isLatest()) status = done;
			pushToast(done);
		} catch {
			if (!isLatest()) return;
			field?.focus();
			field?.select();
			status = 'Selected. Press Ctrl+C (or Cmd+C) to copy.';
		}
	}

	async function more() {
		if (stale()) return;
		const isLatest = claim();
		try {
			await navigator.share({ title: target.title, text, url });
		} catch (error) {
			if (isLatest() && !(error instanceof DOMException && error.name === 'AbortError')) status = 'Could not open sharing. Copy the link instead.';
		}
	}

	async function download() {
		if (!qr || stale()) return;
		const isLatest = claim();
		try {
			const blob = await qrPngBlob(qr);
			if (asker && !asker.isCurrent()) return;
			const link = document.createElement('a');
			link.href = URL.createObjectURL(blob);
			link.download = `${target.title.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'share'}-nntune.png`;
			link.click();
			setTimeout(() => URL.revokeObjectURL(link.href), 1000);
		} catch {
			if (isLatest()) status = 'Could not save the image. Try again.';
		}
	}
</script>

<dialog
	bind:this={dialog}
	aria-label="Share {target.title}"
	{onclose}
	onclick={(event) => { if (event.target === dialog) dialog?.close(); }}
>
	<div class="body">
		<header>
			{#if target.artUrl}
				<img src={target.artUrl} alt="" width="56" height="56" />
			{/if}
			<div class="heading">
				<h1>{target.title}</h1>
				{#if target.subtitle}<p class="subtitle">{target.subtitle}</p>{/if}
			</div>
			<form method="dialog">
				<button type="submit" class="icon" aria-label="Close">
					<svg viewBox="0 0 24 24" width="20" height="20" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" /></svg>
				</button>
			</form>
		</header>

		<section aria-label="Link">
			<div class="row">
				<input bind:this={linkField} readonly value={url} aria-label="Link" onfocus={(event) => event.currentTarget.select()} />
				<button type="button" class="primary" onclick={() => copy(url, linkField, 'Link copied')}>Copy link</button>
			</div>
			{#if target.kind === 'track'}
				<div class="row start">
					<label class="check"><input type="checkbox" bind:checked={useStart} /> Start at</label>
					<input
						class="time"
						bind:value={startText}
						disabled={!useStart}
						inputmode="numeric"
						autocomplete="off"
						aria-label="Start time, minutes and seconds"
						aria-invalid={startInvalid}
						aria-describedby={startInvalid ? 'share-start-hint' : undefined}
					/>
					{#if startInvalid}<span id="share-start-hint" class="hint">Use minutes and seconds, like 1:30.</span>{/if}
				</div>
			{/if}
		</section>

		<section aria-label="Share to">
			<ul class="social">
				{#each links as link (link.name)}
					<li><a href={link.href} target={link.href.startsWith('mailto:') ? undefined : '_blank'} rel="noopener noreferrer">{link.name}</a></li>
				{/each}
				{#if canShare}<li><button type="button" onclick={more}>More…</button></li>{/if}
			</ul>
		</section>

		{#if qr}
			<section class="scan" aria-label="Scan to open">
				<div class="qr">{@html qr}</div>
				<div>
					<p class="scan-title">Scan to open</p>
					<button type="button" onclick={download}>Download image</button>
				</div>
			</section>
		{/if}

		<details ontoggle={(event) => (embedOpen = event.currentTarget.open)}>
			<summary>Embed</summary>
			{#if sizes.length > 1}
				<fieldset class="sizes">
					<legend>Size</legend>
					{#each sizes as option (option.id)}
						<label class="check"><input type="radio" name="share-embed-size" value={option.id} checked={option.id === size.id} onchange={() => (sizeId = option.id)} /> {option.label} ({option.width}x{option.height})</label>
					{/each}
				</fieldset>
			{/if}
			<textarea bind:this={embedField} readonly rows="4" aria-label="Embed code" onfocus={(event) => event.currentTarget.select()}>{code}</textarea>
			<button type="button" onclick={() => copy(code, embedField, 'Embed code copied')}>Copy embed code</button>
			{#if embedOpen}
				<div class="preview">
					<iframe src={embedUrl(origin, target.kind, target.id)} title="Embed preview" width={size.width} height={size.height} loading="lazy"></iframe>
				</div>
			{/if}
		</details>

		<p class="status" role="status">{status}</p>
	</div>
</dialog>

<style>
	dialog {
		inline-size: min(30rem, calc(100vw - 2rem));
		max-block-size: min(90dvh, 48rem);
		padding: 0;
		border: 0;
		border-radius: var(--nt-radius-dialog);
		background: var(--nt-bg-raised);
		color: var(--nt-fg);
		box-shadow: var(--nt-shadow);
		overflow: auto;
	}
	dialog:modal { overscroll-behavior: contain; }
	dialog::backdrop {
		background: var(--nt-scrim);
		overflow: hidden;
		overscroll-behavior: contain;
	}
	.body { display: grid; gap: var(--nt-space-px-16); padding: var(--nt-space-px-24); }
	header { display: flex; align-items: center; gap: var(--nt-space-px-12); }
	header img { border-radius: var(--nt-radius-sm); object-fit: cover; flex: none; }
	.heading { flex: 1; min-inline-size: 0; }
	h1 { margin: 0; font-size: var(--nt-text-xl); line-height: var(--nt-leading-sm); overflow-wrap: anywhere; }
	.subtitle { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); overflow-wrap: anywhere; }
	section { display: grid; gap: var(--nt-space-px-8); }
	.row { display: flex; align-items: center; gap: var(--nt-space-px-8); flex-wrap: wrap; }
	.row input[readonly] { flex: 1; min-inline-size: 0; }
	input:not([type='checkbox'], [type='radio']), textarea {
		padding: var(--nt-space-px-12);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius-sm);
		background: var(--nt-surface-pane);
		color: var(--nt-fg);
		font: inherit;
		font-size: var(--nt-text-sm);
	}
	input.time { inline-size: 6rem; flex: none; }
	textarea { inline-size: 100%; box-sizing: border-box; resize: none; font-family: ui-monospace, monospace; margin-block: var(--nt-space-px-8); }
	.check { display: inline-flex; align-items: center; gap: var(--nt-space-px-8); font-size: var(--nt-text-sm); }
	.hint { color: var(--nt-bad-text); font-size: var(--nt-text-sm); }
	button, .social a {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: var(--nt-control-sm);
		padding: var(--nt-space-px-8) var(--nt-space-px-16);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius-pill);
		background: transparent;
		color: var(--nt-fg);
		font: inherit;
		font-size: var(--nt-text-sm);
		font-weight: var(--nt-weight-strong);
		text-decoration: none;
		cursor: pointer;
	}
	button:hover, .social a:hover { background: var(--nt-surface-tint-hover); }
	button.primary { border-color: transparent; background: var(--nt-accent); color: var(--nt-accent-fg); }
	button.primary:hover { background: var(--nt-accent); filter: brightness(1.1); }
	button.icon { padding: var(--nt-space-px-8); border-color: transparent; }
	:is(button, a, input, textarea, summary):focus-visible {
		outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring);
		outline-offset: var(--nt-focus-ring-offset);
	}
	.social { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); margin: 0; padding: 0; list-style: none; }
	.scan { grid-auto-flow: column; justify-content: start; align-items: center; gap: var(--nt-space-px-16); }
	.qr { inline-size: 8.5rem; }
	.qr :global(svg) { display: block; inline-size: 100%; block-size: auto; }
	.scan-title { margin: 0 0 var(--nt-space-px-8); font-weight: var(--nt-weight-strong); }
	details { display: grid; gap: 0; }
	summary { cursor: pointer; font-weight: var(--nt-weight-strong); }
	fieldset { margin: var(--nt-space-px-8) 0 0; padding: 0; border: 0; display: flex; flex-wrap: wrap; gap: var(--nt-space-px-16); }
	legend { padding: 0; margin-block-end: var(--nt-space-px-4); font-size: var(--nt-text-sm); color: var(--nt-fg-muted); }
	.preview { margin-block-start: var(--nt-space-px-12); overflow: auto; }
	.preview iframe { display: block; max-inline-size: 100%; border: 0; border-radius: var(--nt-radius-dialog); background: var(--nt-surface-pane); }
	.status { min-block-size: 1.25em; margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }

	@media (max-width: 800px) {
		dialog {
			inline-size: 100%;
			max-inline-size: none;
			margin: auto 0 0;
			border-end-start-radius: 0;
			border-end-end-radius: 0;
			max-block-size: 90dvh;
		}
		.body { padding: var(--nt-space-px-16); padding-block-end: max(var(--nt-space-px-16), env(safe-area-inset-bottom)); }
	}
</style>
