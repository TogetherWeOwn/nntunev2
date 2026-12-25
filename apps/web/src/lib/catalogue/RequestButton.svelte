<script module lang="ts">
	import { SvelteSet } from 'svelte/reactivity';
	/** What this account asked for, by edition and position. It outlives the button, whose row a page can draw again. */
	const requested = new SvelteSet<string>();
	type Asked = { kind: string; mbid: string; release?: string; place?: { medium_no: number; track_no: number } };
	const keyOf = ({ kind, mbid, release, place }: Asked) => [kind, mbid, release, place?.medium_no, place?.track_no].join(':').toLowerCase();
</script>

<script lang="ts">
	import { onDestroy } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import Icon from '../design/Icon.svelte';
	import { ApiClient, ApiError, type TrackRequestKind } from '../api/client.js';
	import { observeAccountSession, type AccountSession } from '../auth-fence.js';
	import type ContextMenu from '../interactions/ContextMenu.svelte';
	import type { MenuRequest } from '../interactions/context-menu.js';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { quotaSpent, spentMessage } from '../trackRequests.js';
	import { nextUtcMonthStart } from '../billing/planLimit.js';

	let { kind, mbid, release, place, title, round = false, label = 'Request', compactOnMobile = true }: { kind: TrackRequestKind; mbid: string; release?: string; place?: { medium_no: number; track_no: number }; title: string; round?: boolean; label?: string; compactOnMobile?: boolean } = $props();
	const key = $derived(keyOf({ kind, mbid, release, place }));
	const unavailable = 'Track requests aren’t available right now.';
	let busy = $state(false);
	let failure = $state.raw<{ key: string; message: string; reference?: string }>();
	let choice = $state.raw<{ key: string; Menu: typeof ContextMenu; menu: MenuRequest }>();
	let button = $state<HTMLButtonElement>();
	let abort: AbortController | undefined;
	const account = observeAccountSession(() => {
		abort?.abort();
		failure = undefined;
		choice = undefined;
	});
	onDestroy(() => { abort?.abort(); account.dispose(); });

	function confirm(owner: AccountSession, asked: string) {
		if (!owner.isCurrent()) return;
		requested.add(asked);
		owner.signal.addEventListener('abort', () => requested.clear(), { once: true });
	}

	async function ask(position = place) {
		if (busy) return;
		const target = { key, kind, mbid, release, place: position };
		busy = true;
		failure = undefined;
		const { signal } = (abort = new AbortController());
		try {
			const owner = await account.capture();
			if (signal.aborted) return;
			if (!owner) return void (failure = { key: target.key, message: unavailable });
			const options = { baseUrl: PUBLIC_API_BASE_URL };
			const binding = await new ApiClient({ ...options, session: { owner } }).readSessionBinding(signal);
			const client = new ApiClient({ ...options, session: { owner, binding } });
			const summary = await client.readTrackRequests(signal);
			if (signal.aborted || !owner.isCurrent()) return;
			if (!summary.eligible) return void (failure = { key: target.key, message: unavailable });
			// The summary omits release and position. Only the write can confirm an exact
			// duplicate, which the server still accepts when the monthly quota is spent.
			const open = summary.requests.some((row) => row.status === 'open' && row.kind === target.kind && row.mbid === target.mbid.toLowerCase());
			if (open && !target.release) return void confirm(owner, target.key);
			if (!open && quotaSpent(summary.quota)) return void (failure = { key: target.key, message: spentMessage(summary.quota, nextUtcMonthStart()) });
			try {
				await client.createTrackRequest(target.kind, target.mbid, signal, target.release, target.place);
			} catch (cause) {
				// The API also answers 404 when the release lists the song more than once and no position says which.
				if (!target.release || target.place || !(cause instanceof ApiError && cause.status === 404)) throw cause;
				const { release, tracks } = await client.readTrackRequestRelease(target.release, signal);
				const listed = tracks.filter((track) => track.recording_mbid === target.mbid.toLowerCase());
				if (listed.length < 2) throw cause;
				// Few songs need the menu, so only they load it.
				const { default: Menu } = await import('../interactions/ContextMenu.svelte');
				if (signal.aborted || !owner.isCurrent()) return;
				// A member supports one position of a song, so one they already asked for is the answer.
				const asked = listed.find((track) => track.supporting);
				if (!asked) {
					const { left: x, bottom: y } = button!.getBoundingClientRect();
					choice = { key: target.key, Menu, menu: { invoker: button!, label: `Which ${title}?`, x, y, actions: listed.map(({ medium_no, track_no }) => ({
						label: `Request disc ${medium_no}, track ${track_no}`, hint: release.title, run: () => void ask({ medium_no, track_no })
					})) } };
					return;
				}
				target.place = asked;
			}
			confirm(owner, target.key);
			confirm(owner, keyOf(target));
		} catch (cause) {
			if (signal.aborted) return;
			// The API keeps the member's earlier choice of edition and position until that request closes.
			if (cause instanceof ApiError && cause.status === 409 && cause.code === 'conflict' && cause.message === 'an earlier shared request is still open')
				return void (failure = { key: target.key, message: 'An earlier shared request is still open.' });
			failure = { key: target.key, message: 'The request wasn’t sent. Try again.', reference: cause instanceof ApiError ? cause.requestId : undefined };
		} finally {
			busy = false;
		}
	}
</script>

<span class="request" class:round>
	{#if requested.has(key)}
		<span class="state" role="status">
			{#if round}<Icon name="check" size={20} /><span class="nt-visually-hidden">Requested: {title}</span>{:else}Requested{/if}
		</span>
	{:else}
		<button bind:this={button} type="button" class="ask" aria-label={`Request ${title}`} aria-busy={busy} disabled={busy} onclick={() => ask()}>
			<Icon name="download" size={round ? 20 : 16} />{#if !round}<span class:compactOnMobile>{label}</span>{/if}
		</button>
	{/if}
	{#if failure?.key === key}
		<span class="failure" role="alert">{failure.message}{#if failure.reference} <ErrorReference reference={failure.reference} />{/if}</span>
	{/if}
	{#if choice?.key === key}<choice.Menu request={choice.menu} onclose={() => (choice = undefined)} />{/if}
</span>

<style>
	.request { position: relative; display: inline-flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: var(--nt-space-px-8); }
	.state { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.request.round .state { display: grid; place-items: center; inline-size: var(--nt-control); block-size: var(--nt-control); border-radius: 50%; background: var(--nt-surface-raised); }
	button.ask { gap: var(--nt-space-px-4); min-block-size: 0; padding: var(--nt-space-px-4) var(--nt-space-px-12); border: 1px solid var(--nt-fg-muted); border-radius: var(--nt-radius-pill); background: transparent; color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); white-space: nowrap; cursor: pointer; }
	button.ask:hover { border-color: var(--nt-fg); }
	.request.round button.ask { inline-size: var(--nt-control); block-size: var(--nt-control); padding: 0; border-radius: 50%; background: var(--nt-surface-raised); }
	.failure { font-size: var(--nt-text-xs); white-space: normal; }
	@media (max-width: 30rem) { .failure { max-inline-size: 6rem; } }
	@media (max-width: 30rem) { .compactOnMobile { position: absolute; inline-size: 1px; block-size: 1px; overflow: hidden; clip-path: inset(50%); } }
	.request.round .failure { position: absolute; inset-inline-end: 0; inset-block-end: calc(100% + var(--nt-space-px-8)); inline-size: max-content; max-inline-size: 14rem; }
</style>
