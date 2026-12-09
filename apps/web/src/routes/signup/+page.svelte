<script lang="ts">
	import '#lib/design/page.css';
	import { onDestroy, tick } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { afterNavigate, goto } from '$app/navigation';
	import { page } from '$app/state';
	import type { RegisterStartResponse } from '#lib/api/client.js';
	import type { ApiError } from '#lib/api/errors.js';
	import { isMemberInviteCode } from '#lib/api/invites.js';
	import { stashSignedInEmail } from '#lib/signed-in-email.js';

	// By name: the error class loads with the API client, after the first request.
	const isApiError = (error: unknown): error is ApiError => error instanceof Error && error.name === 'ApiError';

	// Teardown is permanent even when a transport or authenticator ignores abort.
	const attempt = new AbortController();
	onDestroy(() => attempt.abort());
	let emailInput = $state<HTMLInputElement>();
	let codeInput = $state<HTMLInputElement>();

	let email = $state('');
	let magicCode = $state('');
	let inviteCode = $state('');
	let inviteFromLink = $state(false);
	let inviteError = $state('');
	let privateListening = $state(false);
	let pending: RegisterStartResponse | null = $state(null);
	let status = $state<
		| 'idle'
		| 'working'
		| 'code-sent'
		| 'finishing'
		| 'code-error'
		| 'dismissed'
		| 'created'
		| 'unsupported'
		| 'error'
	>('idle');

	const finishLocked = $derived(status === 'finishing' || status === 'created');
	const passkeysSupported =
		typeof window !== 'undefined' &&
		typeof window.PublicKeyCredential !== 'undefined';

	async function captureInvite() {
		const url = new URL(window.location.href);
		const params = new URLSearchParams(url.hash.slice(1));
		if (!params.has('invite')) return;
		const codes = params.getAll('invite');
		// A shallow replace retains the old URL in router history state. Use a
		// regular same-route replacement so neither the address nor state keeps it.
		url.hash = '';
		try {
			await goto(url, { replace: true, reset: false, state: { ...page.state } });
		} catch {
			return;
		}
		// Sending an email code may validate the invite. Only enrollment spends it.
		if (!attempt.signal.aborted && window.location.href === url.href &&
			!finishLocked && codes.length === 1 && isMemberInviteCode(codes[0])) {
			inviteCode = codes[0];
			inviteFromLink = true;
		}
	}

	afterNavigate(() => { void captureInvite(); });

	function updateInvite() {
		inviteFromLink = false;
		if (inviteError) {
			inviteError = '';
			status = pending ? 'code-sent' : 'idle';
		}
	}

	function inviteRejection(error: unknown): string {
		return isApiError(error) && error.code === 'invalid_invite' ? error.message : '';
	}

	let webauthn: Promise<typeof import('#lib/webauthn.js')> | undefined;
	function webauthnModule() {
		return (webauthn ??= import('#lib/webauthn.js').catch((error) => {
			webauthn = undefined;
			throw error;
		}));
	}

	async function startAccount(event: SubmitEvent) {
		event.preventDefault();
		if (
			attempt.signal.aborted ||
			status === 'working' ||
			status === 'finishing' ||
			email.trim().length === 0
		) return;
		if (!passkeysSupported) {
			status = 'unsupported';
			return;
		}
		status = 'working';
		inviteError = '';
		const attemptedEmail = email.trim();
		const attemptedInvite = inviteCode.trim() || undefined;
		try {
			// The API answers the same shape for every email (never an
			// existence oracle) and mails an inbox-proof code when the
			// address can still enroll.
			// The passkey helpers load now so the later passkey prompt (after the
			// emailed code) runs inside the same user gesture with no fetch. A failed prefetch
			// must not block the emailed code; the passkey step loads them again.
			const [{ ApiClient }] = await Promise.all([import('#lib/api/client.js'), webauthnModule().catch(() => {})]);
			if (attempt.signal.aborted) return;
			const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL });
			const options = await client.registerStart(attemptedEmail, attempt.signal, attemptedInvite);
			if (attempt.signal.aborted) return;
			pending = options;
			status = 'code-sent';
			await tick();
			if (attempt.signal.aborted) return;
			codeInput?.focus();
		} catch (error) {
			if (attempt.signal.aborted) return;
			if (isApiError(error) && error.paywall) {
				status = 'idle';
				return;
			}
			inviteError = inviteRejection(error);
			status = 'error';
		}
	}

	/**
	 * Retryable ceremony interruption: `NotAllowedError` / `AbortError`
	 * can mean dismissal, timeout, or an unavailable authenticator. No
	 * finish call was sent, so the code and challenge are unconsumed
	 * (their expiry still applies). Server (`ApiError`) paths never
	 * carry these names.
	 */
	function isPasskeyDismissal(error: unknown): boolean {
		const name = (error as { name?: unknown } | null)?.name;
		return name === 'NotAllowedError' || name === 'AbortError';
	}

	async function startOver() {
		if (attempt.signal.aborted || status === 'working' || status === 'finishing') return;
		// Back to the email step with a clean slate: the recovery path
		// when a failure after the single-use claims (expired challenge,
		// duplicate credential) means this attempt can never succeed.
		pending = null;
		magicCode = '';
		inviteCode = '';
		inviteFromLink = false;
		inviteError = '';
		status = 'idle';
		await tick();
		if (attempt.signal.aborted) return;
		emailInput?.focus();
	}

	async function finishAccount(event: SubmitEvent) {
		event.preventDefault();
		if (
			attempt.signal.aborted ||
			pending === null ||
			finishLocked ||
			magicCode.trim().length === 0
		) return;
		status = 'finishing';
		inviteError = '';
		try {
			// Already loaded by startAccount; awaiting a settled promise keeps the click's gesture.
			const { serializePublicKeyCredential, toCreationOptions, toRegistrationOptions } = await webauthnModule();
			// The server returns only {challenge, user_id, rp_id}; the full
			// creation options are assembled client-side (see
			// toRegistrationOptions).
			const credential = await navigator.credentials.create({
				signal: attempt.signal,
				publicKey: toCreationOptions(
					toRegistrationOptions(pending.challenge, pending.rp_id, email.trim())
				)
			});
			if (attempt.signal.aborted) return;
			if (!(credential instanceof PublicKeyCredential)) {
				throw new Error('no public-key credential');
			}
			const serialized = serializePublicKeyCredential(credential);
			const response = serialized.response as Record<string, unknown>;
			const attestationObject = response.attestationObject;
			const clientDataJSON = response.clientDataJSON;
			const credentialId = serialized.id;
			if (
				typeof attestationObject !== 'string' ||
				typeof clientDataJSON !== 'string' ||
				typeof credentialId !== 'string'
			) {
				throw new Error('credential missing attestation fields');
			}
			// Exact finish shape (the API rejects unknown fields): the
			// emailed code proves inbox control before the key enrolls.
			// Load the purge before the request: a failed import must not follow a created account.
			const [{ ApiClient }, { invalidateLibraryCache }] = await Promise.all([
				import('#lib/api/client.js'),
				import('#lib/library/cache.js')
			]);
			if (attempt.signal.aborted) return;
			const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL });
			const result = await client.registerFinish(
				{
					challenge: pending.challenge,
					credentialId,
					attestationObject,
					clientDataJson: clientDataJSON,
					magicToken: magicCode.trim(),
					...(inviteCode.trim().length > 0 ? { inviteCode: inviteCode.trim() } : {})
				},
				attempt.signal
			);
			if (attempt.signal.aborted) return;
			privateListening = result.private_listening === true;
			const purge = invalidateLibraryCache();
			status = 'created';
			stashSignedInEmail(email.trim());
			await purge;
			if (!attempt.signal.aborted) {
				if (privateListening) window.location.href = '/library';
				else window.location.href = '/account/billing';
			}
		} catch (error) {
			if (attempt.signal.aborted) return;
			if (isApiError(error) && error.paywall) {
				// Keep the retryable code form and single-use challenge available.
				status = 'code-sent';
				return;
			}
			if (isPasskeyDismissal(error)) {
				// Interrupted before any finish call: keep the typed code
				// and the pending challenge so the user retries in place.
				status = 'dismissed';
				return;
			}
			// Keep non-invite errors generic and stay on the code step.
			inviteError = inviteRejection(error);
			status = 'code-error';
		}
	}
</script>

<svelte:window onhashchange={captureInvite} />

<svelte:head>
	<title>NNTune — get started</title>
	<meta name="description" content="Create your NNTune account with an invite code and a passkey. If you need a subscription, choose an account plan after signup." />
</svelte:head>

<main class="nt-auth" id="main-content">
	<h1>Get started</h1>
	<p class="nt-auth-note">
		Create your account with an invite code and a passkey. Enter your invite code before requesting an email code.
	</p>
	{#if status === 'code-sent' || status === 'finishing' || status === 'code-error' || status === 'dismissed' || status === 'created'}
		<form method="post" onsubmit={finishAccount}>
			<p id="signup-code-guidance" role="status">
				We emailed a sign-in link and a code to {email.trim()} — enter the code here to
				prove the address is yours, then touch your security key when asked. (Don't use
				the link for this step; it signs you in instead.)
			</p>
			{#if status === 'dismissed'}
				<p id="signup-dismissal" role="alert">
					Passkey creation didn't complete. Possible reasons: You dismissed the passkey prompt,
					it timed out, or no authenticator was available. Your code is still valid until it
					expires. Try again when you're ready.
				</p>
			{/if}
			{#if status === 'code-error'}
				<p id="signup-code-error" role="alert">
					{inviteError || "That didn't work — re-enter the email code and invite code and try again. If it keeps failing, start over to get a fresh code."}
				</p>
			{/if}
			{#if status === 'code-sent' || status === 'dismissed' || status === 'code-error'}
				<button class="nt-button nt-button--ghost" type="button" onclick={startOver}>
					Start over
				</button>
			{/if}
			<label class="nt-field">
				Email code
				<input
					type="text"
					name="magic_code"
					required
					autocomplete="one-time-code"
					bind:this={codeInput}
					aria-invalid={status === 'code-error' && !inviteError}
					aria-describedby={`signup-code-guidance${status === 'code-error' && !inviteError ? ' signup-code-error' : status === 'dismissed' ? ' signup-dismissal' : ''}`}
					bind:value={magicCode}
					disabled={finishLocked}
				/>
			</label>
			<label class="nt-field">
				Invite code
				<input
					type="text"
					name="invite_code"
					autocomplete="off"
					aria-required="true"
					aria-invalid={Boolean(inviteError)}
					aria-describedby={inviteError ? 'signup-code-error' : undefined}
					bind:value={inviteCode}
					oninput={updateInvite}
					disabled={finishLocked}
				/>
			</label>
			<button class="nt-button" type="submit" disabled={finishLocked}>
				{status === 'finishing' ? 'Creating…' : 'Finish creating account'}
			</button>
		</form>
	{:else}
		{#if inviteFromLink}<p role="status">Invite link added. Enter your email to get started.</p>{/if}
		<form method="post" onsubmit={startAccount}>
			<label class="nt-field" for="signup-email">
				Email
				<input
					id="signup-email"
					data-testid="signup-email"
					type="email"
					name="email"
					required
					autocomplete="username"
					bind:this={emailInput}
					aria-invalid={status === 'error' && !inviteError}
					aria-describedby={status === 'error' && !inviteError ? 'signup-email-error' : undefined}
					bind:value={email}
					disabled={status === 'working'}
				/>
			</label>
			<label class="nt-field" for="signup-invite">
				Invite code
				<input id="signup-invite" type="text" name="invite_code" autocomplete="off" aria-required="true" bind:value={inviteCode}
					aria-invalid={Boolean(inviteError)} aria-describedby={inviteError ? 'signup-email-error' : undefined}
					oninput={updateInvite}
					disabled={status === 'working'} />
			</label>
			<button
				data-testid="signup-submit"
				class="nt-button"
				type="submit"
				disabled={status === 'working'}
			>
				{status === 'working' ? 'Creating…' : 'Create account with passkey'}
			</button>
		</form>
	{/if}
	{#if status === 'working'}
		<p role="status">Sending your email code…</p>
	{:else if status === 'finishing'}
		<p role="status">Creating your passkey and finishing account setup…</p>
	{:else if status === 'unsupported'}
		<p role="status">
			This browser does not support passkeys. <a href="/login">Sign in with an email link</a>
			instead.
		</p>
	{:else if status === 'error'}
		<p id="signup-email-error" data-testid="signup-error" role="alert">{inviteError || 'Something went wrong. Try again.'}</p>
	{:else if status === 'created'}
		<p role="status">{privateListening ? 'Account created. Opening Library…' : 'Account created — taking you to choose your plan…'}</p>
	{/if}
	<p class="nt-auth-note">Already have an account? <a href="/login">Sign in</a>.</p>
</main>
