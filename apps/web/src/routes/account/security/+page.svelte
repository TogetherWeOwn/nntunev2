<script lang="ts">
	import '#lib/design/page.css';
	import { onDestroy, onMount } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import type { PageProps } from './$types';
	import { ApiClient, ApiError } from '#lib/api/client.js';
	import { listener } from '#lib/listener/index.svelte.js';
	import { generation } from '#lib/auth-fence.js';
	import { notifyLocalAuthTransition } from '#lib/auth-transition.js';
	import { clearSignedInEmail } from '#lib/signed-in-email.js';
	import { invalidateLibraryCache } from '#lib/library/cache.js';
	import { signingOut } from '#lib/shell/signing-out.svelte.js';
	import { pushToast } from '#lib/shell/toasts.js';

	type Props = { data?: Partial<PageProps['data']> | void };
	let { data = { sessionCheckFailed: false } }: Props = $props();
	const client = (fetchFn?: typeof fetch) => new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, fetchFn });
	let alive = true;
	let activeToken: symbol | null = null;
	let waitingForEdits = false;
	onDestroy(() => {
		alive = false;
		if (activeToken && !waitingForEdits) {
			signingOut.end(activeToken);
			activeToken = null;
		}
	});

	function crossAuthBoundary() {
		const purge = invalidateLibraryCache();
		clearSignedInEmail();
		notifyLocalAuthTransition();
		return purge;
	}

	function redirectToLogin() {
		if (!alive && !waitingForEdits) return;
		window.location.href = '/login';
	}

	function reportError(message: string, incomplete = false) {
		if (alive) {
			actionError = message;
			revokeIncomplete = incomplete;
		} else if (waitingForEdits) {
			pushToast(message);
		}
	}

	// A static import would add to the list that every page loads, and /login is at its size limit.
	const playlists = () => import('#lib/library/member-playlists.svelte.js').catch(() => null);
	// So that a press does not have to wait for it.
	onMount(() => void playlists());

	let actionError = $state<string | null>(null);
	let revokeIncomplete = $state(false);

	async function signOut() {
		if (!alive) return;
		const token = signingOut.begin('local');
		if (!token) return;
		const pressedGen = generation();
		activeToken = token;
		waitingForEdits = false;
		try {
			actionError = null;
			revokeIncomplete = false;
			try {
				const loaded = await playlists();
				if (!alive) return;
				if (pressedGen && generation() !== pressedGen) return;
				const run = (send?: typeof fetch) => client(send).logout().then(() => true);
				const ok = await (loaded
					? loaded.afterEdits('/v1/session/logout', run, pressedGen, () => {
						waitingForEdits = true;
					})
					: run());
				if (!ok) return;
			} catch (error) {
				if (error instanceof ApiError && error.status === 401) {
					await crossAuthBoundary();
					redirectToLogin();
					return;
				}
				reportError('Could not sign out. Please try again.');
				return;
			}
			await crossAuthBoundary();
			redirectToLogin();
		} finally {
			if (activeToken === token) activeToken = null;
			waitingForEdits = false;
			signingOut.end(token);
		}
	}

	async function signOutEverywhere() {
		if (!alive) return;
		const token = signingOut.begin('everywhere');
		if (!token) return;
		activeToken = token;
		waitingForEdits = false;
		try {
			try {
				const [loaded, owner] = await Promise.all([playlists(), listener.forPress()]);
				if (!alive || owner === null) return;
				if (!owner) throw new Error('No account session');
				if (!alive || !window.confirm('Sign out on every device?')) return;
				actionError = null;
				revokeIncomplete = false;
				// The yes counts only for who was signed in when the question came, and also after the member has gone to another page of the app.
				const run = (send?: typeof fetch, isCurrent?: () => boolean) =>
					client(send).revokeAllSessions(() => (isCurrent ? isCurrent() : owner.isCurrent())).then((done) => !!done);
				const revoked = await (loaded
					? loaded.afterEdits('/v1/session/revoke-all', run, owner.session.generation, () => {
						waitingForEdits = true;
					})
					: run());
				if (!revoked) {
					if (!owner.isCurrent()) {
						reportError(
							'Your session changed before other devices were signed out. Sign in again and repeat Sign out everywhere.',
							true
						);
					}
					return;
				}
			} catch (error) {
				if (error instanceof ApiError && error.status === 401) {
					crossAuthBoundary();
					reportError(
						'Your session expired before other devices were signed out. Sign in again and repeat Sign out everywhere.',
						true
					);
					return;
				}
				reportError('Could not confirm sign out everywhere. Please try again.');
				return;
			}
			await crossAuthBoundary();
			redirectToLogin();
		} finally {
			if (activeToken === token) activeToken = null;
			waitingForEdits = false;
			signingOut.end(token);
		}
	}
</script>

<svelte:head>
	<title>Account security — NNTune v2</title>
	<meta name="description" content="Manage your NNTune sign-in sessions." />
</svelte:head>

<h1 class="nt-workbench-title">Account security</h1>
<p class="nt-page-lead">Sign out of this browser or end every active session on your account.</p>

{#if data.sessionCheckFailed}
	<p role="status">Could not verify your sign-in status. Sign-out actions may fail until the API is reachable.</p>
{/if}

{#if actionError}
	<p role="alert">
		{actionError}
		{#if revokeIncomplete}
			<a href="/login">Sign in again</a>
		{/if}
	</p>
{/if}

<div class="nt-panel nt-actions">
	<button class="nt-button" type="button" onclick={signOut} disabled={signingOut.now}>
		{signingOut.scope === 'local' ? 'Signing out…' : 'Sign out'}
	</button>
	<button class="nt-button nt-button--ghost" type="button" onclick={signOutEverywhere} disabled={signingOut.now}>
		{signingOut.scope === 'everywhere' ? 'Signing out everywhere…' : 'Sign out everywhere'}
	</button>
</div>

