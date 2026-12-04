<script lang="ts">
	import Icon from '#lib/design/Icon.svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { onMount } from 'svelte';
	import { ApiClient, ApiError } from '../api/client.js';
	import { captureAuthFence, type AccountSession } from '../auth-fence.js';
	import { verifiedFavoritesKey, type SnapshotStorage } from './cache.js';
	import { importDeviceLikes, loadLikes, type LibraryLike } from './likes.js';
	import { verifyLibrarySession } from './session-verification.js';

	let { titles, libraryBinding, deviceScope, storageScope, deviceCount, readDeviceIds, retireDeviceIds, onSessionChanged, onVerificationSuspended }: {
		titles: ReadonlyMap<string, string>;
		libraryBinding?: string;
		deviceScope?: string;
		storageScope: SnapshotStorage | null;
		deviceCount: number;
		readDeviceIds: () => string[];
		retireDeviceIds: (key: string, ids: readonly string[], verify: () => Promise<boolean>, run: AccountSession['run']) => Promise<boolean>;
		onSessionChanged: () => void;
		onVerificationSuspended: () => void;
	} = $props();
	let phase = $state<'loading' | 'ready' | 'sign-in' | 'error'>('loading');
	let likes = $state<LibraryLike[]>([]);
	let shelfBinding = $state<string>();
	let shelfSession: AccountSession | undefined;
	let importing = $state(false), feedback = $state('');
	let active: AbortController | undefined;
	const songs = $derived(likes.filter((like) => like.kind === 'track'));
	const canImport = $derived(!!shelfBinding && shelfBinding === libraryBinding && !!deviceScope && deviceCount > 0);

	function begin() {
		active?.abort();
		active = new AbortController();
		return active.signal;
	}

	function clientFor(owner: AccountSession, signal: AbortSignal) {
		return new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, signal, session: { owner } });
	}

	function sessionChanged() {
		active?.abort();
		onSessionChanged();
	}

	async function read(signal: AbortSignal, owner: AccountSession, expected?: string) {
		const run: AccountSession['run'] = (work) => owner.run(() => signal.aborted ? undefined : work());
		try {
			const started = await run(() => ({ response: loadLikes(clientFor(owner, signal)) }));
			if (!started) return;
			const result = await started.response;
			const matches = await verify(run, result.binding, signal, owner);
			if (matches === undefined) return;
			await run(() => {
				if (!matches || (expected && expected !== result.binding)) return sessionChanged();
				shelfSession = owner;
				shelfBinding = result.binding;
				likes = result.items;
				phase = 'ready';
			});
		} catch (error) {
			await run(() => { phase = error instanceof ApiError && error.status === 401 ? 'sign-in' : 'error'; });
		} finally {
			if (!signal.aborted && !owner.isCurrent()) onVerificationSuspended();
			else if (!signal.aborted && phase === 'loading') phase = 'error';
		}
	}

	// Box the request so the lock covers dispatch, never the network wait.
	async function verify(run: AccountSession['run'], binding: string, signal: AbortSignal, owner: AccountSession) {
		return (await run(() => ({ response: verifyLibrarySession(binding, signal, owner) })))?.response;
	}

	async function load() {
		const signal = begin(), expected = libraryBinding;
		phase = 'loading';
		const owner = await captureAuthFence();
		if (signal.aborted) return;
		if (!owner) { phase = 'error'; return; }
		await read(signal, owner, expected);
	}

	async function importLikes() {
		const binding = shelfBinding, owner = shelfSession, key = deviceScope;
		if (phase !== 'ready' || importing || !canImport || !binding || !owner || !key) return;
		const signal = begin();
		const session = storageScope;
		const isCurrent = () => !signal.aborted && owner.isCurrent() && libraryBinding === binding &&
			deviceScope === key && verifiedFavoritesKey(session, binding) === key;
		const run: AccountSession['run'] = (work) => owner.run(() => isCurrent() ? work() : undefined);
		importing = true;
		feedback = '';
		try {
			const ids = await run(readDeviceIds);
			if (!ids?.length) return;
			const outcome = await importDeviceLikes(clientFor(owner, signal), ids, {
				binding, isCurrent, run,
				retireConfirmed: (confirmed) => retireDeviceIds(key, confirmed, async () => {
					const matches = await verify(run, binding, signal, owner);
					if (matches === false && !signal.aborted) sessionChanged();
					return matches === true;
				}, run)
			});
			await run(() => {
				if (!outcome) return;
				feedback = {
					'cleanup-failed': 'Favorites were saved to your account, but device cleanup could not finish.',
					'none-confirmed': 'No device favorites were confirmed by your account.',
					partial: 'Some favorites remain on this device.',
					complete: readDeviceIds().length ? 'Some favorites remain on this device.' : 'Device favorites imported.'
				}[outcome];
			});
		} catch (error) {
			if (signal.aborted) return;
			if (error instanceof ApiError && (error.status === 401 || error.status === 412)) sessionChanged();
			else await run(() => { feedback = 'Import could not finish. Unconfirmed favorites are still on this device.'; });
		} finally {
			if (!signal.aborted && !owner.isCurrent()) onVerificationSuspended();
			if (isCurrent()) await read(signal, owner, binding);
			if (active?.signal === signal) importing = false;
		}
	}

	onMount(() => {
		void load();
		return () => active?.abort();
	});
</script>

<section aria-labelledby="liked-songs-heading">
	<h2 class="nt-workbench-heading" id="liked-songs-heading">Liked Songs</h2>
	{#if phase === 'loading'}
		<p role="status">Loading your liked songs…</p>
	{:else if phase === 'sign-in'}
		<p><a href="/login">Sign in</a> to see your liked songs.</p>
	{:else if phase === 'error'}
		<p role="alert">Could not load your liked songs.</p>
		<button class="nt-button nt-button--ghost" type="button" onclick={load}>Retry liked songs</button>
	{:else}
		{#if songs.length === 0}
			<p class="nt-signed-empty">No songs saved to this account yet.</p>
		{:else}
			<ul class="nt-signed-list" role="list">
				{#each songs as song (song.targetId)}
					<li>{(shelfBinding === libraryBinding && titles.get(song.targetId)) || 'Unknown track'}</li>
				{/each}
			</ul>
		{/if}
		{#if canImport || importing || feedback}
			{#if canImport}<p>Import favorites from this device into your signed-in account.</p>{/if}
			<button class="nt-button" type="button" onclick={importLikes} aria-disabled={importing || !canImport}>
				<Icon name="upload" size={18} />
				{importing ? 'Importing…' : 'Import device favorites'}
			</button>
		{/if}
	{/if}
	<p role="status">{feedback}</p>
</section>
