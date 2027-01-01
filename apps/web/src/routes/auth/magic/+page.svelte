<script lang="ts">
	import '#lib/design/page.css';
	import { onMount, tick } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError, StaleSessionError } from '#lib/api/client.js';
	import { PENDING_SIGN_OUT_KEY } from '#lib/auth-fence.js';
	import { invalidateLibraryCache, ownerInDoubt } from '#lib/library/cache.js';
	import {
		clearSignedInEmail,
		readSignedInEmail,
		stashSignedInEmail
	} from '#lib/signed-in-email.js';
	import { readReturnHint, returnPath, signInHref } from '#lib/return-path.js';

	const lifetime = new AbortController();
	const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, signal: lifetime.signal });
	let mounted = false;
	let heading: HTMLHeadingElement | undefined;

	let status = $state<'confirm' | 'working' | 'error' | 'signed-out'>('working');
	let token = $state<string | null>(null);
	let signInPage = $state('/login');
	let redeemError = $state<string | null>(null);
	let signedInEmail = $state<string | null>(null);
	let signingOut = $state(false);
	let sessionChanged = $state(false);
	let signOutError = $state<string | null>(null);

	$effect(() => {
		const branch = status;
		void tick().then(() => {
			if (mounted && status === branch) heading?.focus();
		});
	});

	onMount(() => {
		mounted = true;
		signedInEmail = ownerInDoubt() ? null : readSignedInEmail();
		const captured = new URLSearchParams(window.location.search).get('token');
		window.history.replaceState(null, '', window.location.pathname);
		if (captured === null || captured.length === 0) {
			status = 'error';
		} else {
			token = captured;
			status = 'confirm';
		}
		let expiry: number | undefined;
		const dropHint = () => { signInPage = '/login'; };
		const kept = readReturnHint((until) => {
			expiry = window.setTimeout(dropHint, until - Date.now());
		});
		if (kept !== null) {
			signInPage = signInHref(new URL(kept, window.location.origin));
			window.addEventListener('storage', () => {
				if (readReturnHint() !== kept) dropHint();
			}, { signal: lifetime.signal });
		}
		return () => {
			window.clearTimeout(expiry);
			mounted = false;
			lifetime.abort();
		};
	});

	async function redeem() {
		if (!mounted || status !== 'confirm' || token === null) return;
		redeemError = null;
		status = 'working';
		try {
			const result = await client.finishMagicLink(token);
			if (!mounted) return;
			const purge = invalidateLibraryCache('signin');
			if (typeof result.email === 'string' && result.email.length > 0) {
				stashSignedInEmail(result.email);
			}
			await purge;
			if (!mounted) return;
			window.location.href = returnPath(result.return_path) ?? '/library';
		} catch (error) {
			if (!mounted) return;
			if (error instanceof ApiError && error.paywall) {
				status = 'confirm';
				return;
			}
			if (!(error instanceof ApiError) || (error.status >= 500 && error.status < 600)) {
				redeemError = 'Could not reach NNTune. Try again.';
				signedInEmail = null;
				status = 'confirm';
				return;
			}
			signedInEmail = readSignedInEmail();
			status = 'error';
			try {
				if (window.localStorage.getItem(PENDING_SIGN_OUT_KEY)) {
					void import('#lib/shell/resume-sign-out.js')
						.then(({ resumePendingSignOut }) => resumePendingSignOut())
						.then((done) => {
							if (done && mounted) signedInEmail = null;
						})
						.catch(() => {});
				}
			} catch {}
		}
	}

	async function signOut() {
		if (!mounted || signingOut) return;
		signingOut = true;
		signOutError = null;
		try {
			await client.logout();
		} catch (error) {
			if (!mounted) return;
			if (!(error instanceof ApiError && error.status === 401)) {
				signOutError = 'Could not sign out. Try again.';
				if (error instanceof StaleSessionError) {
					clearSignedInEmail();
					signedInEmail = null;
					sessionChanged = true;
					signOutError = 'The browser session changed. Nothing was signed out.';
				}
				signingOut = false;
				return;
			}
		}
		if (!mounted) return;
		invalidateLibraryCache();
		clearSignedInEmail();
		signedInEmail = null;
		signingOut = false;
		status = 'signed-out';
	}

	function retryLink() {
		signOutError = null;
		status = 'confirm';
	}
</script>

<svelte:head>
	<title>NNTune — signing you in</title>
	<meta name="description" content="Redeem your NNTune email sign-in link." />
</svelte:head>

<main class="nt-auth" id="main-content">
	<h1 bind:this={heading} tabindex="-1">Sign in</h1>
	{#if status === 'confirm' || status === 'working'}
		{#if signedInEmail !== null}
			<p role="status">
				You're currently signed in as <strong>{signedInEmail}</strong>. This link signs
				you into a different account only after you confirm — if you didn't ask for it,
				don't continue.
			</p>
		{/if}
		<p role="status">
			Sign in with this email link? Only continue if you just asked NNTune to email you a
			sign-in link. If someone sent you this link out of the blue, don't continue — you'd be
			signed into <em>their</em> account, not yours, and anything you enter next would be
			saved there.
		</p>
		{#if redeemError !== null}
			<p role="alert">{redeemError}</p>
		{/if}
		<button class="nt-button" type="button" onclick={redeem} disabled={status === 'working'}>
			Sign in with this link
		</button>
		{#if status === 'working'}
			<p role="status">Signing you in…</p>
		{:else}
			<p class="nt-auth-note"><a href={signInPage}>Cancel — request a new one</a></p>
		{/if}
	{:else if status === 'signed-out'}
		<p role="status">
			Signed out. If that link belongs to another account, open it again now — or
			<a href={signInPage}>request a fresh one</a>.
		</p>
		{#if token !== null}
			<button class="nt-button" type="button" onclick={retryLink}>
				Try this link again
			</button>
		{/if}
	{:else}
		<p role="alert">
			This sign-in link didn't work — it may have expired or already been used.
			{#if signedInEmail !== null}
				You're still signed in as <strong>{signedInEmail}</strong>, so the link was left
				unused: if it belongs to a different account, sign out first and then open it
				again.
			{:else}
				If you are signed in to a different account, sign out first and then open it
				again.
			{/if}
			<a href={signInPage}>Request a new one</a>.
		</p>
		{#if signOutError !== null}
			<p role="alert">{signOutError}</p>
		{/if}
		<button
			class="nt-button nt-button--ghost"
			type="button"
			onclick={signOut}
			disabled={signingOut}
		>
			{signingOut
				? 'Signing out…'
				: signedInEmail !== null
					? `Sign out ${signedInEmail}`
					: sessionChanged ? 'Sign out the current browser session' : 'Sign out and try this link again'}
		</button>
	{/if}
</main>
