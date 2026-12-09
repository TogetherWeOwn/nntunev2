<script lang="ts">
	import '#lib/design/page.css';
	import { onDestroy, onMount } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import type { ApiError } from '#lib/api/errors.js';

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
			// The ceremony chunk loads before the authenticator prompt, so the prompt follows the click.
			const { signInWithPasskey: ceremony } = await import('#lib/passkey-login.js');
			if (attempt.signal.aborted) return;
			await ceremony(attemptedEmail, attempt.signal);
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

<main class="nt-auth" id="main-content">
	<h1>Sign in</h1>

	<section aria-labelledby="passkey-heading">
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

	<section aria-labelledby="magic-link-heading">
		<h2 id="magic-link-heading">Email link</h2>
		<form onsubmit={sendMagicLink}>
			<label class="nt-field" for="login-email">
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

	<p class="nt-auth-note">New here? <a href="/signup">Create an account</a>.</p>
</main>

