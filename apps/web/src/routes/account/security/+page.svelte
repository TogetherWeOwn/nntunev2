<script lang="ts">
	import '#lib/design/page.css';
	import { onDestroy } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import type { PageProps } from './$types';
	import { ApiClient, ApiError } from '#lib/api/client.js';
	import { notifyLocalAuthTransition } from '#lib/auth-transition.js';
	import { clearSignedInEmail } from '#lib/signed-in-email.js';
	import { invalidateLibraryCache } from '#lib/library/cache.js';

	type Props = { data?: Partial<PageProps['data']> | void };
	let { data = { sessionCheckFailed: false } }: Props = $props();
	const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL });
	let alive = true;
	onDestroy(() => {
		alive = false;
	});

	function crossAuthBoundary() {
		const purge = invalidateLibraryCache();
		clearSignedInEmail();
		notifyLocalAuthTransition();
		return purge;
	}

	function redirectToLogin() {
		if (!alive) return;
		window.location.href = '/login';
	}

	// Loaded at the press: a static import would add to the list that every page loads, and /login is at its size limit.
	const playlists = () => import('#lib/library/member-playlists.svelte.js');

	let busy = $state<'local' | 'everywhere' | null>(null);
	let actionError = $state<string | null>(null);
	let revokeIncomplete = $state(false);

	async function signOut() {
		if (!alive || busy !== null) return;
		busy = 'local';
		actionError = null;
		revokeIncomplete = false;
		try {
			if (!await (await playlists()).afterEdits(() => client.logout().then(() => true))) {
				busy = null;
				if (alive) actionError = 'Could not sign out. Please try again.';
				return;
			}
		} catch (error) {
			if (error instanceof ApiError && error.status === 401) {
				await crossAuthBoundary();
				redirectToLogin();
				return;
			}
			if (!alive) return;
			actionError = 'Could not sign out. Please try again.';
			busy = null;
			return;
		} finally {
			if (!alive) busy = null;
		}
		await crossAuthBoundary();
		redirectToLogin();
	}

	async function signOutEverywhere() {
		if (!alive || busy !== null) return;
		busy = 'everywhere';
		try {
			const revoked = await (await playlists()).afterEdits(() => client.revokeAllSessions(() => {
				if (!alive || !window.confirm('Sign out on every device?')) return false;
				actionError = null;
				revokeIncomplete = false;
				return true;
			}));
			if (!revoked) { busy = null; return; }
		} catch (error) {
			if (error instanceof ApiError && error.status === 401) {
				crossAuthBoundary();
				if (!alive) return;
				actionError =
					'Your session expired before other devices were signed out. Sign in again and repeat Sign out everywhere.';
				revokeIncomplete = true;
				busy = null;
				return;
			}
			if (!alive) return;
			actionError = 'Could not confirm sign out everywhere. Please try again.';
			busy = null;
			return;
		} finally {
			if (!alive) busy = null;
		}
		await crossAuthBoundary();
		redirectToLogin();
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
	<button class="nt-button" type="button" onclick={signOut} disabled={busy !== null}>
		{busy === 'local' ? 'Signing out…' : 'Sign out'}
	</button>
	<button class="nt-button nt-button--ghost" type="button" onclick={signOutEverywhere} disabled={busy !== null}>
		{busy === 'everywhere' ? 'Signing out everywhere…' : 'Sign out everywhere'}
	</button>
</div>

