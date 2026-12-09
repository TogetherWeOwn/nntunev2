<script lang="ts">
	import '#lib/design/page.css';
	import { onDestroy, onMount } from 'svelte';
	import { goto } from '$app/navigation';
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
		startCheckout,
		signupUrlForCheckoutFailure
	} from '#lib/billing/billingClient.js';

	// Static fallback mirror first (signed-out visitors have no session for
	// GET /v1/plans); signed-in visitors hydrate from plan data on mount so
	// prices/caps render from the plans table, never a second copy here.
	let plans = $state<Plan[]>(listSelectablePlans());
	// The server-rendered buttons cannot start checkout until this component
	// mounts, so keep them disabled instead of silently dropping an early click.
	let mounted = $state(false);
	let checkoutError: string | null = $state(null);
	let pendingPlan: string | null = $state(null);
	let alive = true;
	onDestroy(() => {
		alive = false;
	});

	onMount(async () => {
		try {
			const dtos = await fetchPlans();
			if (!alive) return;
			const hydrated = dtos
				.map((dto) => planFromDTO(dto))
				.filter((plan): plan is Plan => plan !== undefined && plan.id !== 'free');
			plans = hydrated.length ? hydrated : plans.map((plan) => ({ ...plan, selectable: false }));
		} catch {
			/* Signed-out visitors and failed reads keep the static pricing mirror. */
		} finally {
			if (alive) mounted = true;
		}
	});

	async function choose(planId: string) {
		// Serialize plan selections: ignore any activation while a checkout
		// request is already in flight (defense in depth alongside the
		// disabled buttons below).
		if (!alive || !mounted || pendingPlan !== null) return;
		checkoutError = null;
		pendingPlan = planId;
		try {
			const url = await startCheckout(planId);
			if (!alive) return;
			window.location.href = url;
			// Keep pendingPlan set on success: assigning location.href only
			// starts the cross-origin navigation, and the page stays
			// interactive until the checkout host responds. Clearing the
			// lock here would let a second activation issue another
			// checkout whose navigation replaces this one.
		} catch (err) {
			if (!alive) return;
			try {
				// Signed-out visitors have no session cookie: send them to signup
				// with the plan carried along instead of a raw 401 alert.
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
			until your hours reset (the 1st, 00:00 UTC) or you upgrade — a track already
			playing finishes. Every plan plays one stream at a time; starting playback on a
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
