<script lang="ts">
	import '#lib/design/page.css';
	import { onMount } from 'svelte';
	import {
		ApiClient, ApiError, ADMIN_PLAN_ID, isTrackRequestQuota, TRACK_REQUEST_QUOTA_MAX, TRACK_REQUEST_QUOTA_UNLIMITED,
		type AdminPlan, type AdminPlanAssignment, type PlanTrackRequestFeature
	} from '#lib/api/client.js';
	import { observeAccountSession, type AccountSession as Fence } from '#lib/auth-fence.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import { LIBRARY_AUTH_TRANSITION_KEY } from '#lib/library/cache.js';

	type Feature = { enabled: boolean; quota: string; revision: number; stored: PlanTrackRequestFeature };
	const account = observeAccountSession(clear);
	const unavailable = 'Plans are unavailable. Reload this page to check access again.';
	const reauth = 'Sign out and sign in again, then reopen this page to make changes.';
	const sessionChanged = 'Your session changed. Reload this page to continue.';
	const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' });
	const UNLIMITED = String(TRACK_REQUEST_QUOTA_UNLIMITED);
	const dollars = (cents: number) => `$${(cents / 100).toFixed(2)}`;
	const hours = (seconds: number) => (seconds / 3600).toFixed(1);

	let owner: Fence | undefined;
	let binding: string | undefined;
	let plans = $state.raw<AdminPlan[] | null>(null);
	let assignments = $state.raw<AdminPlanAssignment[]>([]);
	let features = $state<Record<string, Feature>>({});
	let request = $state<AbortController>();
	let busy = $state('');
	let error = $state('');
	let notice = $state('');
	let planError = $state('');
	let featureError = $state('');
	let memberError = $state('');
	let confirming = $state('');
	let heading: HTMLHeadingElement;

	let editing = $state(false);
	let formId = $state('');
	let formPrice = $state('');
	let formHours = $state('');
	let formStreams = $state('1');
	let formHidden = $state(false);
	let formEnabled = $state(true);

	let assignEmail = $state('');
	let assignPlan = $state('');
	let assignEnd = $state('');

	function clear(message = unavailable) {
		if (plans && heading?.parentElement?.contains(document.activeElement)) heading.focus();
		request?.abort();
		request = undefined;
		busy = notice = planError = featureError = memberError = confirming = '';
		owner = binding = undefined;
		plans = null;
		assignments = [];
		features = {};
		error = message;
	}

	function denied(cause: unknown): boolean {
		if (!(cause instanceof ApiError)) return false;
		if (cause.code === 'reauth_required') return clear(reauth), true;
		if ([401, 403, 404].includes(cause.status)) return clear(), true;
		if (cause.status === 412) return clear(sessionChanged), true;
		return false;
	}

	// The server's own words for a refused change, plus the reference the owner can quote.
	function describe(cause: unknown, fallback: string): string {
		if (!(cause instanceof ApiError)) return fallback;
		const said = cause.status >= 400 && cause.status < 500 && !cause.message.startsWith('request failed with status')
			? `${cause.message}. ` : '';
		return `${said}${fallback}${cause.requestId ? ` Reference: ${cause.requestId}.` : ''}`;
	}

	onMount(() => {
		const unsubscribe = subscribeLocalAuthTransition(() => clear());
		void load();
		return () => { account.dispose(); unsubscribe(); clear(); };
	});

	async function run<T>(fence: Fence | undefined, send: (client: ApiClient, signal: AbortSignal) => Promise<T>,
		apply: (result: T, fence: Fence) => void, fail: (cause: unknown) => void) {
		account.prepare();
		const attempt = new AbortController();
		request = attempt;
		try {
			const guard = fence ?? await account.capture();
			const sent = guard && await guard.run(() => attempt.signal.aborted ? undefined : {
				result: send(new ApiClient({ baseUrl: '', session: { owner: guard, binding } }), attempt.signal)
					.then((value) => () => apply(value, guard), (cause) => () => fail(cause))
			});
			const publish = sent && await sent.result;
			if (attempt.signal.aborted) return;
			const applied = publish && await guard?.run(() => {
				if (!attempt.signal.aborted) publish();
				return true;
			});
			if (!applied && !attempt.signal.aborted) clear();
		} finally {
			if (request === attempt) { request = undefined; busy = ''; }
		}
	}

	async function load() {
		await run(undefined, (client, signal) => client.readSessionBinding(signal), (read, fence) => {
			owner = fence;
			binding = read;
		}, (cause) => denied(cause) || clear());
		if (!owner) return;
		await reload(owner, true);
	}

	async function reload(fence: Fence, first = false) {
		await run(fence, (client, signal) => client.readAdminPlans(signal), (read) => {
			plans = read.plans;
			assignments = read.assignments;
			if (!assignPlan || !read.plans.some((plan) => plan.id === assignPlan)) assignPlan = read.plans[0]?.id ?? '';
		}, (cause) => {
			if (denied(cause)) return;
			if (first) clear();
			else planError = describe(cause, 'Couldn’t refresh the plans. Reload to see current values.');
		});
		if (owner !== fence || !plans) return;
		await run(fence, (client, signal) => client.readAdminPlanFeatures(signal), (read) => {
			features = Object.fromEntries(read.plans.map((row) => [row.plan_id, {
				enabled: row.enabled, quota: String(row.monthly_quota ?? 0), revision: row.revision, stored: row
			}]));
		}, (cause) => {
			// Only the configured request owner may change request settings; the plans stay usable.
			if (cause instanceof ApiError && cause.status === 404) featureError = 'Only the request owner can change request settings.';
			else if (!denied(cause)) featureError = describe(cause, 'Couldn’t read the request settings. Reload to try again.');
		});
	}

	function resetForm() {
		editing = false;
		formId = formPrice = formHours = '';
		formStreams = '1';
		formHidden = false;
		formEnabled = true;
		planError = '';
	}

	function edit(plan: AdminPlan) {
		editing = true;
		formId = plan.id;
		formPrice = (plan.priceCents / 100).toFixed(2);
		formHours = String(plan.streamHoursMonth);
		formStreams = String(plan.maxConcurrentStreams);
		formHidden = plan.hidden;
		formEnabled = plan.enabled;
		planError = notice = '';
	}

	async function savePlan(event: SubmitEvent) {
		event.preventDefault();
		if (request || !owner) return;
		const id = formId.trim();
		const price = formPrice.trim();
		const streams = Number(formStreams);
		if (!ADMIN_PLAN_ID.test(id) || id === 'free')
			return void (planError = 'Plan ID: start with a letter, then 1 to 31 lowercase letters, digits or hyphens. “free” is reserved.');
		if (!/^\d{1,5}(\.\d{1,2})?$/.test(price) || Number(price) > 10000) return void (planError = 'Price: enter dollars per month up to 10000, like 8 or 8.50. Use 0 for a free plan.');
		if (!/^\d{1,7}$/.test(formHours.trim()) || Number(formHours) > 1000000) return void (planError = 'Stream hours per month: enter a whole number up to 1000000.');
		if (!Number.isInteger(streams) || streams < 1 || streams > 16) return void (planError = 'Concurrent streams: enter a whole number from 1 to 16.');
		const input = { priceCents: Math.round(Number(price) * 100), streamHoursMonth: Number(formHours), maxConcurrentStreams: streams,
			hidden: formHidden, enabled: formEnabled };
		const fence = owner;
		planError = notice = '';
		busy = 'plan';
		await run(fence, (client, signal) => client.writeAdminPlan(id, input, signal), (saved) => {
			notice = `Saved the ${saved.id} plan.`;
			resetForm();
		}, (cause) => { if (!denied(cause)) planError = describe(cause, 'The plan wasn’t saved. Check the plans below before trying again.'); });
		if (owner === fence) await reload(fence);
	}

	const parseQuota = (draft: string) => /^(-1|[0-9]+)$/.test(draft) ? Number(draft) : NaN;
	const featureDirty = (feature: Feature) =>
		feature.enabled !== feature.stored.enabled || parseQuota(feature.quota) !== (feature.stored.monthly_quota ?? 0);

	async function saveFeature(event: SubmitEvent, planId: string) {
		event.preventDefault();
		const feature = features[planId];
		if (request || !owner || !feature || !featureDirty(feature)) return;
		const quota = parseQuota(feature.quota);
		if (!isTrackRequestQuota(quota))
			return void (featureError = `Enter a whole number of requests from 0 to ${TRACK_REQUEST_QUOTA_MAX}, or -1 for unlimited.`);
		const fence = owner;
		featureError = notice = '';
		busy = `feature:${planId}`;
		const input = { enabled: feature.enabled, monthly_quota: quota, expected_revision: feature.revision };
		await run(fence, (client, signal) => client.writeAdminPlanFeature(planId, input, signal), () => {
			notice = `Saved request settings for ${planId}.`;
		}, (cause) => {
			if (denied(cause)) return;
			featureError = describe(cause, cause instanceof ApiError && cause.status === 409
				? `The ${planId} request settings changed elsewhere. The page has been refreshed.`
				: 'The request settings weren’t saved.');
		});
		if (owner === fence) await reload(fence);
	}

	async function assign(event: SubmitEvent) {
		event.preventDefault();
		if (request || !owner) return;
		const email = assignEmail.trim();
		if (!email || !assignPlan) return void (memberError = 'Enter the member’s email and choose a plan.');
		let endsAt: number | null = null;
		if (assignEnd) {
			const [year, month, day] = assignEnd.split('-').map(Number);
			// The chosen day is the last day of the term, in UTC.
			endsAt = Date.UTC(year, month - 1, day + 1) / 1000;
			if (!Number.isFinite(endsAt) || endsAt * 1000 <= Date.now()) return void (memberError = 'The last day must be in the future.');
		}
		const fence = owner;
		const planId = assignPlan;
		memberError = notice = '';
		busy = 'assign';
		await run(fence, (client, signal) => client.assignAdminMemberPlan({ email, planId, endsAt }, signal), (saved) => {
			notice = `${saved.email} is now on ${saved.planId}.`;
			assignEmail = assignEnd = '';
		}, (cause) => { if (!denied(cause)) memberError = describe(cause, 'The plan wasn’t assigned.'); });
		if (owner === fence) await reload(fence);
	}

	async function endTerm(row: AdminPlanAssignment) {
		if (request || !owner) return;
		const fence = owner;
		memberError = notice = '';
		busy = `end:${row.userId}`;
		await run(fence, (client, signal) => client.endAdminMemberPlan(row.userId, signal), () => {
			confirming = '';
			notice = `Ended ${row.email}’s term. They can still sign in, but must choose a plan and pay to continue.`;
		}, (cause) => { if (!denied(cause)) memberError = describe(cause, 'The term wasn’t ended.'); });
		if (owner === fence) await reload(fence);
	}
</script>

<svelte:window onpagehide={() => clear()} onpageshow={({ persisted }) => { if (persisted) { clear(''); void load(); } }} onstorage={({ key }) => { if (key === LIBRARY_AUTH_TRANSITION_KEY) clear(); }} />
<svelte:head><title>NNTune — Plans</title></svelte:head>

<main class="nt-page nt-page--wide" id="main-content">
	<h1 class="nt-workbench-title" tabindex="-1" bind:this={heading}>Plans</h1>
	{#if error}<p role="alert">{error}</p>{/if}
	{#if plans}
		<div role="status">{busy ? 'Saving…' : notice}</div>

		<section aria-labelledby="plans-heading">
			<h2 class="nt-workbench-heading" id="plans-heading">Plans</h2>
			<p>Hidden plans don’t appear on the pricing page; you can still assign them to a member. A disabled plan can’t be chosen at checkout. The free plan is built in and not listed.</p>
			{#if plans.length}
				<!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users need to scroll the table.) -->
				<div class="nt-table-wrap" tabindex="0" role="region" aria-labelledby="plans-caption">
					<table class="nt-table">
						<caption id="plans-caption" class="nt-visually-hidden">Plans</caption>
						<thead>
							<tr>
								<th scope="col">Plan</th><th scope="col">Price per month</th><th scope="col">Stream hours per month</th>
								<th scope="col">Concurrent streams</th><th scope="col">Hidden</th><th scope="col">Enabled</th>
								<th scope="col">Active members</th><th scope="col">Actions</th>
							</tr>
						</thead>
						<tbody>
							{#each plans as plan (plan.id)}
								<tr>
									<th scope="row">{plan.id}</th>
									<td class="nt-num">{dollars(plan.priceCents)}</td>
									<td class="nt-num">{plan.streamHoursMonth}</td>
									<td class="nt-num">{plan.maxConcurrentStreams}</td>
									<td>{plan.hidden ? 'Hidden' : 'Shown'}</td>
									<td>{plan.enabled ? 'Enabled' : 'Disabled'}</td>
									<td class="nt-num">{plan.members}</td>
									<td><button type="button" class="nt-button" aria-label={`Edit ${plan.id}`} aria-disabled={!!request} onclick={() => edit(plan)}>Edit</button></td>
								</tr>
							{/each}
						</tbody>
					</table>
				</div>
			{:else}
				<p class="nt-empty">No plans yet. Create one below.</p>
			{/if}

			<form class="nt-panel" aria-labelledby="plan-form-heading" onsubmit={savePlan}>
				<h3 id="plan-form-heading">{editing ? `Edit ${formId}` : 'Create a plan'}</h3>
				<label class="nt-field" for="plan-id">Plan ID</label>
				<input id="plan-id" bind:value={formId} readonly={editing} autocomplete="off" spellcheck="false" />
				<label class="nt-field" for="plan-price">Price per month (USD)</label>
				<input id="plan-price" bind:value={formPrice} inputmode="decimal" autocomplete="off" />
				<label class="nt-field" for="plan-hours">Stream hours per month</label>
				<input id="plan-hours" bind:value={formHours} inputmode="numeric" autocomplete="off" />
				<label class="nt-field" for="plan-streams">Concurrent streams</label>
				<input id="plan-streams" bind:value={formStreams} inputmode="numeric" autocomplete="off" />
				<div class="check"><input id="plan-hidden" type="checkbox" bind:checked={formHidden} /><label for="plan-hidden">Hidden from the pricing page</label></div>
				<div class="check"><input id="plan-enabled" type="checkbox" bind:checked={formEnabled} /><label for="plan-enabled">Enabled</label></div>
				{#if planError}<p role="alert">{planError}</p>{/if}
				<div class="controls">
					<button class="nt-button" aria-disabled={!!request}>{editing ? 'Save plan' : 'Create plan'}</button>
					{#if editing}<button type="button" class="nt-button" onclick={resetForm}>Cancel</button>{/if}
				</div>
			</form>
		</section>

		<section aria-labelledby="features-heading">
			<h2 class="nt-workbench-heading" id="features-heading">Track requests per plan</h2>
			<p>Turn requests on for a plan and set how many a member may make each month. Use -1 for unlimited. Save each plan separately.</p>
			{#if featureError}<p role="alert">{featureError}</p>{/if}
			{#each plans as plan (plan.id)}
				{@const feature = features[plan.id]}
				{#if feature}
					<form class="nt-panel" aria-label={`Requests for ${plan.id}`} onsubmit={(event) => saveFeature(event, plan.id)}>
						<h3>{plan.id}</h3>
						<div class="check">
							<input id={`req-${plan.id}-on`} type="checkbox" bind:checked={feature.enabled} disabled={busy === `feature:${plan.id}`} />
							<label for={`req-${plan.id}-on`}>Requests</label>
						</div>
						<label class="nt-field" for={`req-${plan.id}-quota`}>Requests per month</label>
						<div class="controls">
							<input id={`req-${plan.id}-quota`} bind:value={feature.quota} inputmode="numeric" autocomplete="off" readonly={busy === `feature:${plan.id}`} />
							<button class="nt-button" aria-label={`Save requests for ${plan.id}`} aria-disabled={!!request || !featureDirty(feature)}>Save</button>
						</div>
					</form>
				{/if}
			{/each}
		</section>

		<section aria-labelledby="members-heading">
			<h2 class="nt-workbench-heading" id="members-heading">Members on owner plans</h2>
			<p>Assign any plan, including a hidden one, to a member without checkout. Ending a term keeps the record. The member can still sign in, but the library, catalogue, playback and requests stay off until they choose a plan and pay.</p>
			{#if memberError}<p role="alert">{memberError}</p>{/if}
			{#if assignments.length}
				<!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users need to scroll the table.) -->
				<div class="nt-table-wrap" tabindex="0" role="region" aria-labelledby="members-caption">
					<table class="nt-table">
						<caption id="members-caption" class="nt-visually-hidden">Members on owner plans</caption>
						<thead>
							<tr>
								<th scope="col">Email</th><th scope="col">Plan</th><th scope="col">Price paid</th><th scope="col">Assigned</th>
								<th scope="col">Ends</th><th scope="col">Status</th><th scope="col">Stream hours this month</th>
								<th scope="col">Requests this month</th><th scope="col">Actions</th>
							</tr>
						</thead>
						<tbody>
							{#each assignments as row (row.userId)}
								<tr>
									<th scope="row">{row.email}</th>
									<td>{row.planId}</td>
									<td class="nt-num">{dollars(row.priceCents)}</td>
									<td>{dateFormat.format(row.assignedAt * 1000)}</td>
									<td>{row.endsAt === null ? 'No end date' : dateFormat.format(row.endsAt * 1000)}</td>
									<td>{row.active ? 'Active' : 'Ended'}</td>
									<td class="nt-num">{hours(row.streamSecondsMonth)}</td>
									<td class="nt-num">{row.requestsMonth}</td>
									<td>
										{#if row.active}
											{#if confirming === row.userId}
												<div class="nt-actions">
													<span>End {row.email}’s term now?</span>
													<button type="button" class="nt-button" aria-label={`Confirm end term: ${row.email}`}
														aria-disabled={!!request} onclick={() => endTerm(row)}>End term</button>
													<button type="button" class="nt-button" onclick={() => { confirming = ''; }}>Keep</button>
												</div>
											{:else}
												<button type="button" class="nt-button" aria-label={`End term: ${row.email}`}
													aria-disabled={!!request} onclick={() => { confirming = row.userId; }}>End term</button>
											{/if}
										{/if}
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				</div>
			{:else}
				<p class="nt-empty">No members have been assigned a plan.</p>
			{/if}

			<form class="nt-panel" aria-labelledby="assign-heading" onsubmit={assign}>
				<h3 id="assign-heading">Assign plan</h3>
				<label class="nt-field" for="assign-email">Member email</label>
				<input id="assign-email" type="email" bind:value={assignEmail} autocomplete="off" spellcheck="false" />
				<label class="nt-field" for="assign-plan">Plan</label>
				<select id="assign-plan" bind:value={assignPlan}>
					{#each plans as plan (plan.id)}
						<option value={plan.id}>{plan.id}{plan.hidden ? ' (Hidden)' : ''}{plan.enabled ? '' : ' (Disabled)'}</option>
					{/each}
				</select>
				<label class="nt-field" for="assign-end">Last day, UTC (optional; leave empty for no end date)</label>
				<input id="assign-end" type="date" bind:value={assignEnd} />
				<div class="controls"><button class="nt-button" aria-disabled={!!request || !plans.length}>Assign plan</button></div>
			</form>
		</section>
	{:else if !error}
		<p role="status">Checking access…</p>
	{/if}
</main>

<style>
	form { max-inline-size: 32rem; display: grid; gap: var(--nt-space-px-12); margin-block: var(--nt-space-px-12); }
	h3 { margin: 0; font-size: inherit; font-weight: var(--nt-weight-strong); }
	.check { display: flex; align-items: center; gap: var(--nt-space-px-8); min-block-size: var(--nt-control); }
	.check input { inline-size: 1.25rem; block-size: 1.25rem; }
	.controls { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); }
	.controls input { inline-size: 8rem; max-inline-size: 100%; }
	button[aria-disabled='true'] { opacity: 0.65; }
	.nt-table td, .nt-table th { white-space: nowrap; }
</style>
