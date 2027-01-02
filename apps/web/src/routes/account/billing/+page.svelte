<script lang="ts">
	import '#lib/design/page.css';
	import { onDestroy } from 'svelte';
	import { invalidateAll } from '$app/navigation';
	import type { AccountSession } from '#lib/auth-fence.js';
	import { BillingApiError } from '#lib/billing/billingClient.js';
	import { getPlan, planFromDTO, planOrCustom, type Plan } from '#lib/billing/plans.js';
	import { evaluateUsage, formatResetInstant } from '#lib/billing/usage.js';
	import {
		markUsageWarningsShown,
		pendingUsageWarnings
	} from '#lib/billing/usageWarnings.js';
	import type { PageData } from './$types';

	let { data }: { data: PageData } = $props();
	let retired = $state.raw<AccountSession>();
	let warning = $state<{ period: string; planId: string; threshold: number } | null>(null);
	let actionError = $state<string | null>(null);
	let busy = $state<'checkout' | 'portal' | null>(null);
	const accountEnded = $derived(!!data.owner && (retired === data.owner || !data.owner.isCurrent()));

	$effect.pre(() => {
		const owner = data.owner;
		if (!owner) return;
		const clear = () => {
			retired = owner;
			warning = null;
			actionError = null;
			busy = null;
		};
		if (!owner.isCurrent()) clear();
		owner.signal.addEventListener('abort', clear, { once: true });
		return () => owner.signal.removeEventListener('abort', clear);
	});

	let hydratedPlan = $state<Plan | null>(null);
	let planHydrationDone = $state(false);
	$effect(() => {
		void data.loadSeq;
		const planId = data.planId;
		planHydrationDone = false;
		let cancelled = false;
		(async () => {
			try {
				const { fetchPlans } = await import('#lib/billing/billingClient.js');
				const dtos = await fetchPlans();
				if (cancelled) return;
				const dto = dtos.find((d) => d.id === planId);
				const merged = dto ? planFromDTO(dto) : undefined;
				if (merged) hydratedPlan = merged;
			} catch {} finally {
				if (!cancelled) planHydrationDone = true;
			}
		})();
		return () => {
			cancelled = true;
		};
	});
	const livePlan = $derived(
		hydratedPlan !== null && hydratedPlan.id === data.planId ? hydratedPlan : null
	);

	const plan = $derived(livePlan ?? planOrCustom(data.planId));
	const headingPlan = $derived(
		!data.planUnknown || data.signedOut
			? plan
			: data.subscription?.planId
				? planOrCustom(data.subscription.planId)
				: plan
	);
	const status = $derived.by(() => {
		if (livePlan === null || !data.usage || !data.usageStatus) return data.usageStatus;
		return evaluateUsage(livePlan, data.usage, data.canUpgrade);
	});
	const warningThreshold = $derived(
		warning !== null &&
			data.usage?.period === warning.period &&
			plan.id === warning.planId &&
			status !== null &&
			status.streamFraction >= warning.threshold / 100
			? warning.threshold
			: null
	);

	$effect(() => {
		if (!data.owner?.isCurrent() || !planHydrationDone || !data.usage || !status) return;
		const pending = pendingUsageWarnings(data.usage.period, status.streamFraction);
		if (pending.length === 0) return;
		warning = {
			period: data.usage.period,
			planId: plan.id,
			threshold: pending[pending.length - 1]
		};
		markUsageWarningsShown(data.usage.period, pending);
	});

	let alive = true;
	onDestroy(() => {
		alive = false;
	});

	async function billingAction(action: 'checkout' | 'portal') {
		const owner = data.owner, upgrade = status?.upgradeTo;
		if (!alive || busy || !owner?.isCurrent() || (action === 'checkout' && (!upgrade || !data.canUpgrade))) return;
		const current = () => alive && owner === data.owner && owner.isCurrent();
		actionError = null;
		busy = action;
		try {
			const { startCheckout, openPortal, mayLeave } = await import('#lib/billing/billingClient.js');
			const sent = await owner.run(() => current() ? {
				result: (action === 'checkout' && upgrade ? startCheckout(upgrade, fetch, owner) : openPortal(fetch, owner))
					.then((url) => ({ url }), (cause: unknown) => ({ cause }))
			} : undefined);
			const result = await sent?.result;
			if (!current()) return;
			if (!result) throw new Error('Could not verify your billing session.');
			if ('cause' in result) throw result.cause;
			const leaving = await mayLeave();
			if (!current()) return;
			if (!leaving) return void (busy = null);
			window.location.href = result.url;
		} catch (err) {
			if (!current()) return;
			if (!(err instanceof BillingApiError && err.paywall)) {
				actionError = err instanceof Error ? err.message : action === 'checkout' ? 'Checkout failed' : 'Portal failed';
			}
			busy = null;
		} finally {
			if (!alive) busy = null;
		}
	}
</script>

<!-- Back from Stripe restores this page as it was left, so the button, warning and plan are out of date. -->
<svelte:window onpageshow={({ persisted }) => { if (persisted) { busy = null; warning = null; void invalidateAll(); } }} />

<svelte:head>
	<title>Billing — NNTune v2</title>
</svelte:head>

<h1 class="nt-workbench-title">Billing</h1>

{#if accountEnded}
	<p role="status">Your session changed. Retry to see your current billing details.</p>
	<button class="nt-button nt-button--ghost" onclick={() => invalidateAll()}>Retry</button>
{:else}
{#if data.loadError}
	<p role="alert">{data.loadError}</p>
{/if}

{#if data.planUnknown && !data.signedOut}
	<p role="status">We couldn&apos;t confirm an active plan — showing no-plan defaults.</p>
{/if}

{#if data.signedOut}
	<p><a href="/login">Sign in</a> to see your billing.</p>
{/if}

{#if data.hadFetchError}
	<button class="nt-button nt-button--ghost" onclick={() => invalidateAll()}>Retry</button>
{/if}

<section class="nt-panel" aria-labelledby="plan">
	<h2 class="nt-workbench-heading" id="plan">Current plan: {headingPlan.name}</h2>
	{#if data.assigned && data.subscription}
		{@const periodEnd = data.subscription.currentPeriodEnd}
		{@const ended = data.subscription.state === 'lapsed'}
		<p>
			Set by the owner ·
			{periodEnd ? `${ended ? 'Ended' : 'Ends'} ${new Date(periodEnd).toLocaleDateString()}` : 'No end date'}
		</p>
	{:else if data.subscription?.status}
		{@const periodEnd = data.subscription.currentPeriodEnd}
		<p>
			Status: {data.subscription.state === 'lapsed' && data.subscription.status === 'active' ? 'no current payment' : data.subscription.status}
			{#if periodEnd}
				{@const displayDate = new Date(periodEnd).toLocaleDateString()}
				<!-- HTML datetime requires a positive year and at most millisecond precision. -->
				{#if periodEnd.startsWith('0000-')}
					· period ends {displayDate}
				{:else}
					<!-- HTML also requires a nonnegative sign for a zero offset. -->
					{@const datetime = periodEnd.replace(/(\.\d{3})\d+/, '$1').replace(/-00:?00$/, 'Z')}
					· period ends <time {datetime}>{displayDate}</time>
				{/if}
			{/if}
			{#if data.subscription.cancelAtPeriodEnd}
				· cancels at period end
			{/if}
		</p>
	{/if}
</section>

{#if data.usage && status}
	<section class="nt-panel" aria-labelledby="usage" aria-live="polite">
		<h2 class="nt-workbench-heading" id="usage">Usage for {data.usage.period}</h2>
		<ul>
			<li>
				Streaming: {(data.usage.streamSecondsMonth / 3600).toFixed(1)} / {plan.streamHoursMonth} hrs
				({Math.round(status.streamFraction * 100)}%)
				<progress
					aria-label="Monthly streaming usage"
					aria-valuetext={`${(data.usage.streamSecondsMonth / 3600).toFixed(1)} of ${plan.streamHoursMonth} hours used this month`}
					max={plan.streamHoursMonth * 3600}
					value={Math.min(data.usage.streamSecondsMonth, plan.streamHoursMonth * 3600)}
				>
					{Math.round(status.streamFraction * 100)}%
				</progress>
			</li>
		</ul>
		<p>{formatResetInstant(data.usage.resetsAt)}</p>

		{#if warningThreshold !== null}
			<p role="status">
				You&apos;ve crossed {warningThreshold}% of your {plan.name} listening hours this month.
			</p>
		{/if}

		{#if status.state !== 'ok'}
			<div role={status.state === 'hard' ? 'alert' : 'status'}>
				<p><strong>{status.headline}</strong></p>
				{#if status.detail}<p>{status.detail}</p>{/if}
			</div>
		{/if}
	</section>
{:else if data.usage && data.planId && !status && !data.planUnknown}
	<section class="nt-panel" aria-labelledby="usage">
		<h2 class="nt-workbench-heading" id="usage">Usage for {data.usage.period}</h2>
		<p>Streaming: {(data.usage.streamSecondsMonth / 3600).toFixed(1)} hrs this month</p>
		<p>{formatResetInstant(data.usage.resetsAt)}</p>
	</section>
{/if}

{#if actionError}
	<p role="alert">{actionError}</p>
{/if}

{#if data.owner && !data.signedOut}
	<div class="nt-actions">
		{#if status?.upgradeTo && data.canUpgrade}
			<button class="nt-button" disabled={busy !== null} onclick={() => billingAction('checkout')}>
				{busy === 'checkout' ? 'Starting…' : `Upgrade to ${status.upgradeTo}`}
			</button>
		{/if}
		{#if data.subscription?.state === 'no_subscription' || data.canResubscribe}
			<a class="nt-button" href="/pricing">See plans</a>
		{/if}
		{#if data.canManageBilling}
			<button class="nt-button nt-button--ghost" disabled={busy !== null} onclick={() => billingAction('portal')}>
				{busy === 'portal'
					? 'Opening…'
					: data.manageBillingOnly && !data.canResubscribe
						? 'Manage billing to resolve'
						: 'Manage billing'}
			</button>
		{/if}
	</div>
{/if}
{/if}

<p><a href="/pricing">Compare all plans</a></p>

<style>
	.nt-button { justify-self: start; }
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	progress {
		display: block;
		width: 100%;
		accent-color: var(--nt-accent);
	}
</style>
