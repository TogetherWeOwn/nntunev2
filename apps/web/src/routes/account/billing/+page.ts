import type { PageLoad } from './$types';
import { captureAuthFence } from '#lib/auth-fence.js';
import {
	BillingApiError,
	fetchSubscription,
	fetchUsage,
	type SubscriptionDTO
} from '#lib/billing/billingClient.js';
import { isBuiltInPlan, planOrCustom, resolveEffectivePlan } from '#lib/billing/plans.js';
import { evaluateUsage, type LimitStatus, type UsageSnapshot } from '#lib/billing/usage.js';

export type UsageDTO = UsageSnapshot & { period: string; resetsAt: string };

const LAPSED = new Set([
	'past_due',
	'canceled',
	'unpaid',
	'paused',
	'incomplete',
	'incomplete_expired',
	'trialing'
]);

const FINISHED = new Set(['canceled', 'incomplete_expired']);

// Stripe can still say "active" after the paid time is over, so a notice about it must not.
const standing = (status: string) => (status === 'active' ? 'has no current payment' : `is ${status}`);

interface LoadOutcome<T> {
	value: T | null;
	status: number | null;
	failed: boolean;
}

async function loadOne<T>(read: () => Promise<T>): Promise<LoadOutcome<T>> {
	try {
		return { value: await read(), status: null, failed: false };
	} catch (err) {
		return {
			value: null,
			status: err instanceof BillingApiError ? err.status : null,
			failed: true
		};
	}
}

// On the server SvelteKit's fetch answers relative /v1 reads from this app's own
// routes (404) instead of the API Worker, so these reads run only in the browser.
export const ssr = false;

let loadSequence = 0;

export const load: PageLoad = async ({ fetch }) => {
	const owner = await captureAuthFence();
	const sent = owner && await owner.run(() => ({
		reads: Promise.all([
			loadOne(() => fetchSubscription(fetch, owner)),
			loadOne(() => fetchUsage(fetch, owner))
		] as const)
	}));
	const reads = await sent?.reads;
	const unavailable = { value: null, status: null, failed: true } as const;
	const [sub, use] = reads && owner?.isCurrent() ? reads : [unavailable, unavailable];

	const subscription: SubscriptionDTO | null = sub.value;
	const usage: UsageDTO | null = use.status === 404 ? null : use.value;
	const isLimitStatus = (status: number | null) => status === 402 || status === 429;
	const retryableLimit = sub.status === 429 || use.status === 429;
	const subFailed = sub.failed && !isLimitStatus(sub.status);
	const usageFailed = use.failed && use.status !== 404 && !isLimitStatus(use.status);
	const signedOut = sub.status === 401 || use.status === 401;

	const { plan, planUnknown } = resolveEffectivePlan(subscription);
	const assigned = subscription?.status === 'assigned';
	const ownStatus = assigned ? subscription.billingStatus : undefined;
	const ownUnresolved = ownStatus !== undefined && !FINISHED.has(ownStatus);
	const manageBillingOnly =
		subscription !== null &&
		(subscription.state === 'lapsed' ||
			ownUnresolved ||
			(subscription.status !== null && LAPSED.has(subscription.status)));
	let usageStatus: LimitStatus | null =
		!planUnknown && usage && isBuiltInPlan(plan.id) ? evaluateUsage(plan, usage) : null;
	const canUpgrade = !manageBillingOnly && subscription?.canChangePlan !== false;
	const canResubscribe =
		subscription?.state === 'lapsed' &&
		((subscription.status === null && subscription.planId === null) || (assigned && !ownUnresolved));
	const canManageBilling = assigned ? ownStatus !== undefined : subscription?.state !== 'no_subscription';
	if (!canUpgrade && usageStatus) usageStatus = { ...usageStatus, upgradeTo: null };

	const notices: string[] = [];
	if (signedOut) {
		notices.push('You are signed out — sign in to see your billing.');
	} else if (subFailed && usageFailed) {
		notices.push('Billing backend is not reachable yet — showing defaults.');
	} else {
		if (subFailed)
			notices.push('Could not load your subscription — showing defaults.');
		else if (planUnknown && subscription) {
			notices.push(
				ownUnresolved
					? `Your plan term has ended and your own subscription ${standing(ownStatus).replaceAll('_', ' ')} — manage billing to resolve. Your library, the catalogue and playback resume once it is active again.`
					: assigned
					? 'Your plan term has ended — choose a plan to keep listening. Your library and catalogue stay unavailable until you do.'
					: subscription.state === 'no_subscription'
					? "You don't have a subscription yet — see plans to start listening. Browsing and your library are fully usable."
					: canResubscribe
						? 'Your subscription has ended — see plans to subscribe again. Your library and catalogue stay unavailable until you do.'
						: `Subscription ${standing(subscription.status ?? 'lapsed')} — manage billing to resolve; ${subscription.status === 'incomplete' ? 'playback resumes' : 'your library, the catalogue and playback resume'} once your subscription is active again.`
			);
		} else if (manageBillingOnly && subscription)
			notices.push(
				ownUnresolved
					? `Your own subscription ${standing(ownStatus).replaceAll('_', ' ')} — manage billing to resolve. The plan set by the owner is not affected.`
					: subscription.graceUntil
					? 'Your last payment failed — manage billing to resolve; your plan stays active during the grace period.'
					: 'Your last payment failed — manage billing to resolve; your plan stays active through the end of your paid period.'
			);
		if (usageFailed) notices.push('Could not load usage.');
	}

	const billingPlan =
		manageBillingOnly && subscription?.planId ? planOrCustom(subscription.planId) : undefined;
	return {
		owner,
		loadSeq: ++loadSequence,
		planId: billingPlan?.id ?? plan.id,
		planUnknown,
		signedOut,
		hadFetchError: !signedOut && (subFailed || usageFailed || retryableLimit),
		manageBillingOnly,
		assigned,
		canUpgrade,
		canResubscribe,
		canManageBilling,
		subscription,
		usage,
		usageStatus,
		loadError: notices.length > 0 ? notices.join(' ') : null
	};
};
