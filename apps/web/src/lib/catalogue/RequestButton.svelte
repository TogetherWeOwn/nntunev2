<script module lang="ts">
	import { SvelteSet } from 'svelte/reactivity';
	import { defineListenerStore } from '../listener/index.svelte.js';

	const requestedStore = defineListenerStore(() => new SvelteSet<string>(), () => new SvelteSet<string>());
</script>

<script lang="ts">
	import { onDestroy } from 'svelte';
	import Icon from '../design/Icon.svelte';
	import { ApiError, type TrackRequestKind } from '../api/client.js';
	import { listener, type ListenerOwner } from '../listener/index.svelte.js';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { quotaSpent, spentMessage } from '../trackRequests.js';
	import { nextUtcMonthStart } from '../billing/planLimit.js';

	let { kind, mbid, release, place, title, round = false, label = 'Request', compactOnMobile = true }: {
		kind: TrackRequestKind; mbid: string; release?: string; place?: { medium_no: number; track_no: number };
		title: string; round?: boolean; label?: string; compactOnMobile?: boolean;
	} = $props();
	const key = $derived([kind, mbid, release, place?.medium_no, place?.track_no].join(':').toLowerCase());
	const unavailable = 'Track requests aren’t available right now.';
	let busy = $state(false);
	let failure = $state<{ key: string; message: string; reference?: string }>();
	let abort: AbortController | undefined;
	let activeOwner: ListenerOwner | undefined;
	const requested = $derived(requestedStore.current);
	$effect(() => listener.onSwitch((reason, retired) => {
		if (reason === 'expired' && (!retired || retired !== activeOwner)) return;
		abort?.abort();
		activeOwner = undefined;
		busy = false;
		failure = undefined;
	}));
	onDestroy(() => { abort?.abort(); });

	async function ask() {
		if (busy) return;
		const asked = { key, kind, mbid, release, place };
		busy = true;
		failure = undefined;
		activeOwner = undefined;
		const controller = (abort = new AbortController());
		const { signal } = controller;
		try {
			const owner = await listener.forPress(signal);
			if (signal.aborted || owner === null) return;
			if (!owner) return void (failure = { key: asked.key, message: unavailable });
			activeOwner = owner;
			const binding = await owner.api.readSessionBinding(signal);
			const client = owner.boundApi(binding);
			const summary = await client.readTrackRequests(signal);
			if (signal.aborted || !owner.isCurrent()) return;
			if (!summary.eligible) return void (failure = { key: asked.key, message: unavailable });
			const ownedSet = requestedStore.forOwner(owner);
			// The summary names no edition or place, so only the request itself can tell this song from its
			// other editions. The server accepts an exact repeat even when the quota is spent.
			const open = summary.requests.some((row) => row.status === 'open' && row.kind === asked.kind && row.mbid === asked.mbid.toLowerCase());
			if (open && !asked.release) return void ownedSet.add(asked.key);
			if (!open && quotaSpent(summary.quota)) return void (failure = { key: asked.key, message: spentMessage(summary.quota, nextUtcMonthStart()) });
			await client.createTrackRequest(asked.kind, asked.mbid, signal, asked.release, asked.place);
			if (!signal.aborted && owner.isCurrent()) ownedSet.add(asked.key);
		} catch (cause) {
			if (!signal.aborted) failure = { key: asked.key, message: 'The request wasn’t sent. Try again.', reference: cause instanceof ApiError ? cause.requestId : undefined };
		} finally {
			if (abort === controller) {
				abort = undefined;
				activeOwner = undefined;
				busy = false;
			}
		}
	}
</script>

<span class="request" class:round>
	{#if requested.has(key)}
		<span class="state" role="status">
			{#if round}<Icon name="check" size={20} /><span class="nt-visually-hidden">Requested: {title}</span>{:else}Requested{/if}
		</span>
	{:else}
		<button type="button" class="ask" aria-label={`Request ${title}`} aria-busy={busy} disabled={busy} onclick={ask}>
			<Icon name="download" size={round ? 20 : 16} />{#if !round}<span class:compactOnMobile>{label}</span>{/if}
		</button>
	{/if}
	{#if failure?.key === key}
		<span class="failure" role="alert">{failure.message} {#if failure.reference}<ErrorReference reference={failure.reference} />{/if}</span>
	{/if}
</span>

<style>
	.request { position: relative; display: inline-flex; align-items: center; gap: var(--nt-space-px-8); }
	.state { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.request.round .state { display: grid; place-items: center; inline-size: var(--nt-control); block-size: var(--nt-control); border-radius: 50%; background: var(--nt-surface-raised); }
	button.ask { gap: var(--nt-space-px-4); min-block-size: 0; padding: var(--nt-space-px-4) var(--nt-space-px-12); border: 1px solid var(--nt-fg-muted); border-radius: var(--nt-radius-pill); background: transparent; color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); white-space: nowrap; cursor: pointer; }
	button.ask:hover { border-color: var(--nt-fg); }
	.request.round button.ask { inline-size: var(--nt-control); block-size: var(--nt-control); padding: 0; border-radius: 50%; background: var(--nt-surface-raised); }
	.failure { font-size: var(--nt-text-xs); }
	@media (max-width: 30rem) { .compactOnMobile { position: absolute; inline-size: 1px; block-size: 1px; overflow: hidden; clip-path: inset(50%); } }
	.request.round .failure { position: absolute; inset-inline-end: 0; inset-block-end: calc(100% + var(--nt-space-px-8)); inline-size: max-content; max-inline-size: 14rem; }
</style>
