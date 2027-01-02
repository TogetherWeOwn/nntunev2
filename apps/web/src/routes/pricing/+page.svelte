<script lang="ts">
	import '#lib/design/page.css';
	import { onDestroy, onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { observeAccountSession, signInSettled, subscribeAuthFenceInvalidation } from '#lib/auth-fence.js';
	import {
		listSelectablePlans,
		planFromDTO,
		formatPricePerMonth,
		planButtonName,
		type Plan
	} from '#lib/billing/plans.js';
	import {
		BillingApiError,
		fetchPlans,
		fetchSubscription,
		mayLeave,
		startCheckout,
		signupUrlForCheckoutFailure
	} from '#lib/billing/billingClient.js';

	let plans = $state<Plan[]>(listSelectablePlans());
	let planLocked = $state(false);
	const account = observeAccountSession(() => { planLocked = false; });
	let mounted = $state(false);
	let checkoutError: string | null = $state(null);
	let pendingPlan: string | null = $state(null);
	let alive = true;
	onDestroy(() => {
		alive = false;
		account.dispose();
	});

	onMount(async () => {
		try {
			const dtos = await fetchPlans();
			if (!alive) return;
			const hydrated = dtos
				.map((dto) => planFromDTO(dto))
				.filter((plan): plan is Plan => plan !== undefined && plan.id !== 'free');
			plans = hydrated.length ? hydrated : plans.map((plan) => ({ ...plan, selectable: false }));
		} catch {} finally {
			if (alive) mounted = true;
		}
	});

	$effect(() => {
		if (!mounted || !plans.length || plans.some((plan) => plan.selectable)) return;
		const lifetime = new AbortController();
		let attempt = 0;
		async function refresh() {
			const current = ++attempt;
			planLocked = false;
			try {
				await signInSettled(lifetime.signal);
				const owner = await account.capture();
				if (!owner || current !== attempt || lifetime.signal.aborted) return;
				const subscription = await fetchSubscription(fetch, owner, 'silent');
				if (!lifetime.signal.aborted && current === attempt && owner.isCurrent()) {
					planLocked = subscription.state === 'active' && subscription.canChangePlan === false;
				}
			} catch {}
		}
		subscribeAuthFenceInvalidation(() => queueMicrotask(() => void refresh()), lifetime.signal);
		void refresh();
		return () => lifetime.abort();
	});

	async function choose(planId: string) {
		if (!alive || !mounted || pendingPlan !== null) return;
		checkoutError = null;
		pendingPlan = planId;
		try {
			const url = await startCheckout(planId);
			if (!alive) return;
			const leaving = await mayLeave();
			if (!alive) return;
			if (!leaving) return void (pendingPlan = null);
			window.location.href = url;
		} catch (err) {
			if (!alive) return;
			try {
				const signup = signupUrlForCheckoutFailure(planId, err);
				if (signup) await goto(signup);
				else if (!(err instanceof BillingApiError && err.paywall))
					checkoutError = err instanceof Error ? err.message : 'Checkout failed';
			} finally {
				pendingPlan = null;
			}
		} finally {
			if (!alive) pendingPlan = null;
		}
	}
</script>

<!-- Back from Stripe restores this page as it was left, with a checkout still starting. -->
<svelte:window onpageshow={({ persisted }) => { if (persisted) pendingPlan = null; }} />

<svelte:head>
	<title>Plans and pricing — NNTune v2</title>
	<meta
		name="description"
		content="NNTune v2 plans: Plus, Pro and Max. Every plan includes the full catalogue and lossless audio — plans differ in monthly listening hours. No overage bills, ever."
	/>
</svelte:head>

<main class="nt-page nt-page--wide pricing-page" id="main-content">
	<h1 class="nt-workbench-title">Plans and pricing</h1>
	<p class="nt-page-lead">
		NNTune is an invite-only, curated listening service. Every plan includes the full
		catalogue and lossless audio — plans differ only in how many hours a month you can
		listen. Browsing, search and your library are always available; a plan is what turns
		on playback.
	</p>

	{#if checkoutError}
		<p role="alert">{checkoutError}</p>
	{/if}

	{#if planLocked}
		<p role="status">
			You already have a plan, and changing plans isn&apos;t available yet. Your listening
			hours reset on the 1st of each month, 00:00 UTC.
		</p>
	{/if}

	<ul class="plan-grid" role="list">
		{#each plans as plan (plan.id)}
			<li class="nt-panel plan-card">
				<h2 class="nt-workbench-heading">{plan.name}</h2>
				<p class="plan-price"><strong>{formatPricePerMonth(plan)}</strong></p>
				<p class="nt-muted">{plan.blurb}</p>
				<ul class="plan-facts" role="list">
					<li>{plan.streamHoursMonth} stream hours a month</li>
					<li>{plan.maxConcurrentStreams} concurrent {plan.maxConcurrentStreams === 1 ? 'stream' : 'streams'}</li>
				</ul>
				{#if plan.selectable}
					<button
						class="nt-button"
						aria-label={planButtonName(plan, pendingPlan)}
						disabled={!mounted || pendingPlan !== null}
						onclick={() => choose(plan.id)}
					>
						{pendingPlan === plan.id ? 'Starting…' : 'Choose'}
					</button>
				{:else}
					<span class="nt-muted">Unavailable</span>
				{/if}
			</li>
		{/each}
	</ul>

	<section aria-labelledby="cap">
		<h2 class="nt-workbench-heading" id="cap">What happens at the cap</h2>
		<p>
			No overage bills, ever. When you reach your monthly hours, new playback pauses
			until your hours reset (the 1st, 00:00 UTC) — a track already playing
			finishes. Every plan plays one stream at a time; starting playback on a
			second device hands over from the first.
		</p>
		<p><a href="/account/billing">Check your current usage</a></p>
	</section>
</main>

<style>
	.pricing-page {
		box-sizing: border-box;
		max-inline-size: 68rem;
		margin-inline: auto;
	}
	.pricing-page :is(.nt-page-lead, section p) {
		max-inline-size: 68ch;
	}
	.plan-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(15rem, 1fr));
		gap: var(--nt-space-px-16);
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.plan-card {
		display: flex;
		flex-direction: column;
		gap: var(--nt-space-px-12);
		padding: var(--nt-space-px-24);
		transition:
			translate var(--nt-dur-fast) var(--nt-ease-productive),
			box-shadow var(--nt-dur-fast) var(--nt-ease-productive);
	}
	.plan-card:is(:hover, :focus-within) {
		translate: 0 calc(-1 * var(--nt-space-px-4));
		box-shadow: var(--nt-shadow-overlay);
	}
	.plan-price strong {
		font-size: var(--nt-text-3xl);
		font-weight: var(--nt-weight-display);
		letter-spacing: -0.04em;
	}
	.plan-facts {
		display: grid;
		gap: var(--nt-space-px-4);
		margin: 0 0 var(--nt-space-px-12);
		padding: 0;
		list-style: none;
	}
	.plan-card :is(.nt-button, span) {
		margin-block-start: auto;
	}
	@media (prefers-reduced-motion: reduce) {
		.plan-card {
			transition: none;
		}
		.plan-card:is(:hover, :focus-within) {
			translate: none;
		}
	}
</style>
