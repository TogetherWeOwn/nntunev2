<script lang="ts">
	/**
	 * One line on Liked Songs: songs hearted before accounts had hearts still sit in this browser;
	 * this moves them into the account. Shows only while there are some.
	 */
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError } from '../api/client.js';
	import type { AccountSession } from '../auth-fence.js';
	import { pushToast } from '../shell/toasts.js';
	import { browserStorage, verifiedFavoritesKey } from './cache.js';
	import { loadFavorites, updateStoredFavorites } from './favorites.js';
	import { importDeviceLikes } from './likes.js';
	import type { ListingAccount } from './listing.svelte.js';
	import { verifyLibrarySession } from './session-verification.js';

	let { account, onmoved, onSessionChanged, onVerificationSuspended }: {
		account: ListingAccount; onmoved: () => void; onSessionChanged: () => void; onVerificationSuspended: () => void;
	} = $props();

	const local = browserStorage('local');
	const readIds = () => (account.deviceScope ? loadFavorites(account.storage, local) : []);
	let count = $state(readIds().length);
	let moving = $state(false);
	let active: AbortController | undefined;

	$effect(() => {
		void account;
		count = readIds().length;
		return () => active?.abort();
	});

	// Box the request so the lock covers dispatch, never the network wait.
	async function verify(run: AccountSession['run'], signal: AbortSignal) {
		return (await run(() => ({ response: verifyLibrarySession(account.binding, signal, account.owner) })))?.response;
	}

	async function move() {
		const { binding, owner, storage, deviceScope: key } = account;
		if (moving || !key || !count) return;
		active?.abort();
		const { signal } = (active = new AbortController());
		const isCurrent = () => !signal.aborted && owner.isCurrent() && verifiedFavoritesKey(storage, binding) === key;
		const run: AccountSession['run'] = (work) => owner.run(() => (isCurrent() ? work() : undefined));
		const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, signal, session: { owner } });
		moving = true;
		try {
			const outcome = await importDeviceLikes(client, readIds(), {
				binding, isCurrent, run,
				retireConfirmed: async (confirmed) => !!(await updateStoredFavorites(storage, local, key,
					(stored) => stored.filter((id) => !confirmed.includes(id)), async () => {
						const matches = await verify(run, signal);
						if (matches === false && !signal.aborted) onSessionChanged();
						return matches === true;
					}, run))
			});
			await run(() => {
				count = readIds().length;
				if (!outcome) return;
				const partial = 'Some songs could not be moved. Try again.';
				pushToast({
					'cleanup-failed': 'Saved to Liked Songs, but this device’s old list could not be cleared.',
					'none-confirmed': 'Could not move your songs. Try again.',
					partial,
					complete: count ? partial : 'Moved to Liked Songs.'
				}[outcome]);
			});
		} catch (error) {
			if (signal.aborted) return;
			if (error instanceof ApiError && (error.status === 401 || error.status === 412)) onSessionChanged();
			else pushToast('Could not move your songs. Try again.');
		} finally {
			if (!signal.aborted && !owner.isCurrent()) onVerificationSuspended();
			if (isCurrent()) onmoved();
			moving = false;
		}
	}
</script>

{#if count > 0}
	<div class="banner">
		<p>You have {count} {count === 1 ? 'song' : 'songs'} saved from before hearts.</p>
		<button type="button" class="pill" aria-disabled={moving} onclick={move}>{moving ? 'Moving…' : 'Move to Liked Songs'}</button>
	</div>
{/if}

<style>
	.banner { display: flex; flex-wrap: wrap; align-items: center; gap: var(--nt-space-px-12); padding: var(--nt-space-px-12) var(--nt-space-px-16); border-radius: var(--nt-radius-pane); background: var(--nt-shell-elevated); }
	.banner p { margin: 0; font-size: var(--nt-text-sm); }
	.banner .pill { min-block-size: var(--nt-control-sm); padding: 0 var(--nt-space-px-16); border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-fg); color: var(--nt-bg); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); cursor: pointer; }
</style>
