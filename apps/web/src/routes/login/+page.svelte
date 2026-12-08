<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import type { ApiError } from '#lib/api/errors.js';
	import { stashSignedInEmail } from '#lib/signed-in-email.js';

	// By name: the error class loads with the API client, after the first request.
	const isApiError = (error: unknown): error is ApiError => error instanceof Error && error.name === 'ApiError';

	// Teardown is permanent even when a transport or authenticator ignores abort.
	const attempt = new AbortController();
	onDestroy(() => attempt.abort());
	let hydrated = $state(false);
	onMount(() => {
		hydrated = true;
	});
	let emailInput = $state<HTMLInputElement>();

	let email = $state('');
	let status = $state<'idle' | 'sending' | 'sent' | 'error'>('idle');
	let passkeyStatus = $state<
		'idle' | 'working' | 'unsupported' | 'dismissed' | 'error' | 'email-required'
	>('idle');

	const passkeysSupported =
		typeof window !== 'undefined' &&
		typeof window.PublicKeyCredential !== 'undefined';

	async function sendMagicLink(event: SubmitEvent) {
		event.preventDefault();
		if (attempt.signal.aborted || status === 'sending') return;
		status = 'sending';
		const attemptedEmail = email.trim();
		try {
			const { ApiClient } = await import('#lib/api/client.js');
			if (attempt.signal.aborted) return;
			const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL });
			await client.requestMagicLink(attemptedEmail, attempt.signal);
			if (attempt.signal.aborted) return;
			// Generic either way: the API never reveals which emails exist.
			status = 'sent';
		} catch (error) {
			if (attempt.signal.aborted) return;
			status = isApiError(error) && error.paywall ? 'idle' : 'error';
		}
	}

	/**
	 * Retryable ceremony interruption: `NotAllowedError` / `AbortError`
	 * can mean dismissal, timeout, or an unavailable passkey. The name
	 * alone cannot identify the cause. Server (`ApiError`) paths never
	 * carry these names, so login stays non-enumerating.
	 */
	function isPasskeyDismissal(error: unknown): boolean {
		const name = (error as { name?: unknown } | null)?.name;
		return name === 'NotAllowedError' || name === 'AbortError';
	}

	async function signInWithPasskey() {
		if (passkeyStatus === 'working') return;
		if (attempt.signal.aborted) return;
		const attemptedEmail = email.trim();
		if (!emailInput?.reportValidity() || attemptedEmail.length === 0) {
			passkeyStatus = attemptedEmail.length === 0 ? 'email-required' : 'idle';
			emailInput?.focus();
			return;
		}
		if (!passkeysSupported) {
			passkeyStatus = 'unsupported';
			return;
		}
		passkeyStatus = 'working';
		try {
			// Both chunks load before the ceremony starts, so the authenticator
			// prompt still follows the click without a further fetch.
			const [{ ApiClient }, { serializePublicKeyCredential, toRequestOptions }] = await Promise.all([
				import('#lib/api/client.js'),
				import('#lib/webauthn.js')
			]);
			if (attempt.signal.aborted) return;
			const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL });
			// Email-first login: the API answers the same shape for known
			// and unknown addresses (never an oracle) with an empty
			// allow-list, and the browser offers any local credential.
			const options = await client.loginStart(attemptedEmail, attempt.signal);
			if (attempt.signal.aborted) return;
			const assertion = await navigator.credentials.get({
				signal: attempt.signal,
				publicKey: toRequestOptions({
					challenge: options.challenge,
					rpId: options.rp_id,
					allowCredentials: []
				})
			});
			if (attempt.signal.aborted) return;
			if (!(assertion instanceof PublicKeyCredential)) {
				throw new Error('no public-key credential');
			}
			const serialized = serializePublicKeyCredential(assertion);
			const response = serialized.response as Record<string, unknown>;
			const authenticatorData = response.authenticatorData;
			const clientDataJSON = response.clientDataJSON;
			const signature = response.signature;
			const credentialId = serialized.id;
			if (
				typeof authenticatorData !== 'string' ||
				typeof clientDataJSON !== 'string' ||
				typeof signature !== 'string' ||
				typeof credentialId !== 'string'
			) {
				throw new Error('credential missing assertion fields');
			}
			// Load the purge before the request: a failed import must not follow a signed-in session.
			const { invalidateLibraryCache } = await import('#lib/library/cache.js');
			if (attempt.signal.aborted) return;
			// Exact finish shape (the API rejects unknown fields).
			await client.loginFinish(
				{
					challenge: options.challenge,
					credentialId,
					authenticatorData,
					clientDataJson: clientDataJSON,
					signature
				},
				attempt.signal
			);
			if (attempt.signal.aborted) return;
			stashSignedInEmail(attemptedEmail);
			await invalidateLibraryCache();
			if (!attempt.signal.aborted) window.location.href = '/library';
		} catch (error) {
			if (attempt.signal.aborted) return;
			if (isApiError(error) && error.paywall) {
				passkeyStatus = 'idle';
				return;
			}
			if (isPasskeyDismissal(error)) {
				// Interrupted ceremony: same possible causes for every
				// address, so login stays non-enumerating.
				passkeyStatus = 'dismissed';
				return;
			}
			// Generic: login errors stay non-enumerating, like the API.
			passkeyStatus = 'error';
		}
	}
</script>

<svelte:head>
	<title>NNTune — sign in</title>
	<meta name="description" content="Sign in to NNTune with a passkey or an email magic link." />
</svelte:head>

<main class="nt-public-container nt-public-page nt-public-page--narrow nt-public-card nt-public-stack login-card">
	<h1>Sign in</h1>

	<section class="nt-public-stack" aria-labelledby="passkey-heading">
		<h2 id="passkey-heading">Passkey</h2>
		<p id="passkey-instructions">Enter your email below, then use your passkey.</p>
		<button
			class="nt-button"
			type="button"
			aria-describedby="passkey-instructions"
			onclick={signInWithPasskey}
			disabled={!hydrated || passkeyStatus === 'working'}
		>
			Sign in with passkey
		</button>
		{#if passkeyStatus === 'working'}
			<p role="status">Signing in with your passkey…</p>
		{:else if passkeyStatus === 'email-required'}
			<p role="status">Enter your email to continue with passkey sign-in.</p>
		{:else if passkeyStatus === 'unsupported'}
			<p role="status">This browser does not support passkeys — use an email link instead.</p>
		{:else if passkeyStatus === 'dismissed'}
			<p role="alert">
				Passkey sign-in didn't complete. Possible reasons: You dismissed the passkey prompt,
				it timed out, or no usable passkey was available. Try again or use an email link.
			</p>
		{:else if passkeyStatus === 'error'}
			<p role="alert">Sign-in failed. Try again or use an email link.</p>
		{/if}
	</section>

	<section class="nt-public-stack" aria-labelledby="magic-link-heading">
		<h2 id="magic-link-heading">Email link</h2>
		<form class="nt-public-form" onsubmit={sendMagicLink}>
			<label for="login-email">
				Email
				<input
					id="login-email"
					type="email"
					name="email"
					required
					autocomplete="username"
					bind:this={emailInput}
					bind:value={email}
					disabled={status === 'sending' || passkeyStatus === 'working'}
				/>
			</label>
			<button
				class="nt-button nt-button--ghost"
				type="submit"
				disabled={!hydrated || status === 'sending'}
			>
				{status === 'sending' ? 'Sending…' : 'Email me a sign-in link'}
			</button>
		</form>
		{#if status === 'sent'}
			<p role="status">Check your inbox for a sign-in link.</p>
		{:else if status === 'error'}
			<p role="alert">Something went wrong. Try again.</p>
		{/if}
	</section>

	<p>New here? <a href="/signup">Create an account</a>.</p>
</main>

<style>
	.login-card > section + section {
		padding-block-start: var(--nt-space-4);
		border-block-start: 1px solid var(--nt-border);
	}
</style>
