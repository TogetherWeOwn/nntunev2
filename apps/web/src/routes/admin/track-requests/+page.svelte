<script lang="ts">
	import '#lib/design/signed-in.css';
	import { onMount } from 'svelte';
	import {
		ApiClient, ApiError, isTrackRequestQuota, TRACK_REQUEST_QUOTA_MAX,
		type AdminTrackRequest as TrackRequest, type PlanTrackRequestFeature, type TrackRequestStatus
	} from '#lib/api/client.js';
	import { observeAccountSession, type AccountSession as Fence } from '#lib/auth-fence.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import { LIBRARY_AUTH_TRANSITION_KEY } from '#lib/library/cache.js';
	import { TRACK_REQUEST_STATUS_LABELS } from '#lib/trackRequests.js';

	/** `stale`: a write moved or may have moved this plan's revision; its controls wait for a fresh read. */
	type Plan = PlanTrackRequestFeature & { draftEnabled: boolean; draft: string; error: string; saved: boolean; stale: boolean };
	const account = observeAccountSession(clear);
	const unavailable = 'Track requests are unavailable. Reload this page to check access again.';
	const reauth = 'Sign out and sign in again, then reopen this page to make changes.';
	const sessionChanged = 'Your session changed. Reload this page to continue.';
	const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' });
	let owner: Fence | undefined;
	let queue = $state.raw<TrackRequest[] | null>(null);
	/** The session binding read before the queue; every read and write echoes it. */
	let binding: string | undefined;
	/** Rows written since the last queue read; their actions wait for a reload with the new revision. */
	let unsettled = $state.raw<string[]>([]);
	let plans = $state<Plan[]>([]);
	let request = $state<AbortController>();
	let busy = $state('');
	let notice = $state('');
	let queueError = $state('');
	let plansError = $state('');
	let error = $state('');
	let heading: HTMLHeadingElement;

	function clear(message = unavailable) {
		if (queue && heading?.parentElement?.contains(document.activeElement)) heading.focus();
		request?.abort();
		request = undefined;
		busy = notice = queueError = plansError = '';
		owner = binding = undefined;
		queue = null;
		unsettled = [];
		plans = [];
		error = message;
	}

	/** Shared admin denial handling: hide everything on 401/403/404 or a stale session. */
	function denied(cause: unknown): boolean {
		if (!(cause instanceof ApiError)) return false;
		if (cause.code === 'reauth_required') return clear(reauth), true;
		if ([401, 403, 404].includes(cause.status)) return clear(), true;
		// A replaced session: drop the queue and plan drafts rather than reload them under another admin.
		if (cause.status === 412) return clear(sessionChanged), true;
		return false;
	}

	/** Every read must come from the session the binding read saw; another one clears the page. */
	function sameSession(read: { binding: string }): boolean {
		if (read.binding === binding) return true;
		clear(sessionChanged);
		return false;
	}

	/** Replace the plans with a fresh read, keeping unsaved drafts only for plans that didn't change. */
	function applyPlans(read: { plans: PlanTrackRequestFeature[]; binding: string }) {
		if (!sameSession(read)) return;
		plans = read.plans.map((row) => {
			const old = plans.find((plan) => plan.plan_id === row.plan_id);
			const kept = old && !old.stale && old.revision === row.revision ? old : undefined;
			return { ...row, draftEnabled: kept?.draftEnabled ?? row.enabled, draft: kept?.draft ?? String(row.monthly_quota ?? 0),
				error: kept?.error ?? '', stale: false,
				saved: !!old?.saved && old.enabled === row.enabled && old.monthly_quota === row.monthly_quota };
		});
	}

	onMount(() => {
		const unsubscribe = subscribeLocalAuthTransition(() => clear());
		void load();
		return () => { account.dispose(); unsubscribe(); clear(); };
	});

	/** Read a fresh session binding, then the queue and plans under it. */
	async function load() {
		await run(undefined, (client, signal) => client.readSessionBinding(signal), (read, fence) => {
			owner = fence;
			binding = read;
		}, (cause) => denied(cause) || clear());
		if (!owner) return;
		await run(owner, (client, signal) => client.readAdminTrackRequests(signal), (read) => {
			if (sameSession(read)) queue = read.requests;
		}, (cause) => denied(cause) || clear());
		if (!owner) return;
		await run(owner, (client, signal) => client.readAdminPlanFeatures(signal), applyPlans, (cause) => denied(cause) || clear());
	}

	async function run<T>(fence: Fence | undefined, send: (client: ApiClient, signal: AbortSignal) => Promise<T>,
		apply: (result: T, fence: Fence) => void, fail: (cause: unknown) => void) {
		account.prepare();
		const attempt = new AbortController();
		request = attempt;
		try {
			const guard = fence ?? await account.capture();
			// Box the settled outcome: hold the auth lock for dispatch, not the network wait.
			const sent = guard && await guard.run(() => attempt.signal.aborted ? undefined : {
				// Same origin: the API refuses cross-origin preflights for the admin namespace.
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

	function reloadQueue(fence: Fence) {
		return run(fence, (client, signal) => client.readAdminTrackRequests(signal), (read) => {
			if (!sameSession(read)) return;
			queue = read.requests;
			unsettled = [];
		}, (cause) => { if (!denied(cause)) queueError = 'Couldn’t refresh the queue. Reload to see current statuses.'; });
	}

	async function setStatus(row: TrackRequest, next: TrackRequestStatus) {
		if (request || !owner || unsettled.includes(row.id)) return;
		const fence = owner;
		queueError = notice = '';
		busy = `${row.id}:${next}`;
		// Lock the row until the queue reloads: any write, confirmed or not, may move its revision.
		unsettled = [...unsettled, row.id];
		await run(fence, (client, signal) => client.setAdminTrackRequestStatus(row.id, next, row, signal), () => {
			queue = queue?.map((item) => item.id === row.id ? { ...item, status: next } : item) ?? null;
			notice = `“${row.title}” is now ${TRACK_REQUEST_STATUS_LABELS[next].toLowerCase()}.`;
		}, (cause) => {
			if (denied(cause)) return;
			if (cause instanceof ApiError && cause.status === 409)
				return void (queueError = `“${row.title}” wasn’t changed: its status changed elsewhere, or another request for it is open.`);
			queueError = 'The server didn’t confirm the change. Reload and check the queue before trying again.';
		});
		if (owner === fence) await reloadQueue(fence);
	}

	const parseDraft = (draft: string) => /^[0-9]+$/.test(draft) ? Number(draft) : NaN;
	const isFree = (plan: Plan) => plan.plan_id === 'free';
	const dirty = (plan: Plan) => plan.draftEnabled !== plan.enabled || parseDraft(plan.draft) !== (plan.monthly_quota ?? 0);
	const locked = (plan: Plan) => busy === `plan:${plan.plan_id}` || plan.stale;

	async function savePlan(event: SubmitEvent, plan: Plan) {
		event.preventDefault();
		if (request || !owner || isFree(plan) || plan.stale) return;
		const quota = parseDraft(plan.draft);
		if (!isTrackRequestQuota(quota)) {
			plan.error = `Enter a whole number from 0 to ${TRACK_REQUEST_QUOTA_MAX}.`;
			return;
		}
		if (!dirty(plan)) return;
		const fence = owner;
		plan.error = plansError = '';
		plan.saved = false;
		busy = `plan:${plan.plan_id}`;
		const enabled = plan.draftEnabled;
		// Sent from the revision shown; locked until a fresh read replaces it, since any write may move it.
		const input = { enabled, monthly_quota: quota, expected_revision: plan.revision };
		plan.stale = true;
		await run(fence, (client, signal) => client.writeAdminPlanFeature(plan.plan_id, input, signal), (saved) => {
			plan.enabled = saved.enabled;
			plan.monthly_quota = saved.monthly_quota;
			plan.draftEnabled = saved.enabled;
			plan.draft = String(saved.monthly_quota);
			plan.saved = true;
		}, (cause) => {
			if (denied(cause)) return;
			if (cause instanceof ApiError && cause.status === 422) {
				plan.stale = false;
				plan.error = 'The server rejected this value. Check the allowed range before saving again.';
				return;
			}
			plansError = cause instanceof ApiError && cause.status === 409
				? `The ${plan.plan_id} plan wasn’t saved: it changed elsewhere. Check its current values before saving again.`
				: 'The server didn’t confirm the change. Reload and check the current value before trying again.';
		});
		if (owner === fence && plan.stale) await run(fence, (client, signal) => client.readAdminPlanFeatures(signal), applyPlans,
			(cause) => { if (!denied(cause)) plansError = 'Couldn’t refresh the plans. Reload to see current values.'; });
	}

	const actions: { status: TrackRequestStatus; label: string; when: TrackRequestStatus[] }[] = [
		{ status: 'fulfilled', label: 'Fulfil', when: ['open'] },
		{ status: 'declined', label: 'Decline', when: ['open'] },
		{ status: 'open', label: 'Reopen', when: ['fulfilled', 'declined'] }
	];
</script>

<svelte:window onpagehide={() => clear()} onpageshow={({ persisted }) => { if (persisted) { clear(''); void load(); } }} onstorage={({ key }) => { if (key === LIBRARY_AUTH_TRANSITION_KEY) clear(); }} />
<svelte:head><title>NNTune — Track requests</title></svelte:head>

<main class="nt-workbench-page nt-signed-page">
	<h1 class="nt-workbench-title" tabindex="-1" bind:this={heading}>Track requests</h1>
	{#if error}<p role="alert">{error}</p>{/if}
	{#if queue}
		<section aria-labelledby="queue-heading">
			<h2 class="nt-workbench-heading" id="queue-heading">Queue</h2>
			<p>Open requests come first, most supported first. A request is fulfilled automatically when its music reaches the shared library.</p>
			<div role="status">{busy && !busy.startsWith('plan:') ? 'Saving…' : notice}</div>
			{#if queueError}<p role="alert">{queueError}</p>{/if}
			{#if queue.length}
				<!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users need to scroll the table.) -->
				<div class="table" tabindex="0" role="region" aria-labelledby="queue-caption">
					<table>
						<caption id="queue-caption" class="nt-visually-hidden">Track request queue</caption>
						<thead>
							<tr>
								<th scope="col">Title</th><th scope="col">Artist</th><th scope="col">Type</th>
								<th scope="col">Supporters</th><th scope="col">Status</th><th scope="col">Created</th>
								<th scope="col">Actions</th>
							</tr>
						</thead>
						<tbody>
							{#each queue as row (row.id)}
								<tr>
									<th scope="row">{row.title}</th>
									<td>{row.artist_name ?? '—'}</td>
									<td>{row.kind === 'release' ? 'Release' : 'Track'}</td>
									<td class="num">{row.supporters}</td>
									<td>{TRACK_REQUEST_STATUS_LABELS[row.status]}</td>
									<td>{dateFormat.format(row.created_at * 1000)}</td>
									<td class="actions">
										{#each actions.filter((action) => action.when.includes(row.status)) as action (action.status)}
											<button type="button" class="nt-button" aria-label={`${action.label}: ${row.title}`}
												aria-disabled={!!request || unsettled.includes(row.id)} onclick={() => setStatus(row, action.status)}>{action.label}</button>
										{/each}
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				</div>
			{:else}
				<p class="nt-signed-empty">No requests yet.</p>
			{/if}
		</section>

		{#if plans.length}
			<section aria-labelledby="plans-heading">
				<h2 class="nt-workbench-heading" id="plans-heading">Plan features</h2>
				<p>Each paid plan can turn track requests on and set a monthly quota. Save each plan separately.</p>
				{#if plansError}<p role="alert">{plansError}</p>{/if}
				{#each plans as plan (plan.plan_id)}
					<form aria-labelledby={`plan-${plan.plan_id}-legend`} onsubmit={(event) => savePlan(event, plan)}>
						<fieldset disabled={isFree(plan)}>
							<legend id={`plan-${plan.plan_id}-legend`}>{plan.plan_id}</legend>
							{#if isFree(plan)}<p id={`plan-${plan.plan_id}-help`}>The free plan can’t request tracks.</p>{/if}
							<div class="check">
								<!-- Locked while this plan saves and until a fresh read, so a response can't overwrite a newer edit. -->
								<input id={`plan-${plan.plan_id}-enabled`} type="checkbox" bind:checked={plan.draftEnabled}
									disabled={locked(plan)} onchange={() => { plan.saved = false; }} />
								<label for={`plan-${plan.plan_id}-enabled`}>Requests enabled</label>
							</div>
							<label for={`plan-${plan.plan_id}-quota`}>Monthly quota (requests, 0–{TRACK_REQUEST_QUOTA_MAX})</label>
							<div class="controls">
								<input id={`plan-${plan.plan_id}-quota`} inputmode="numeric" bind:value={plan.draft}
									readonly={locked(plan)} aria-invalid={!!plan.error}
									aria-describedby={plan.error ? `plan-${plan.plan_id}-error` : undefined}
									oninput={() => { plan.error = ''; plan.saved = false; }} />
								{#if !isFree(plan)}
									<button class="nt-button" aria-label={`Save ${plan.plan_id}`}
										aria-disabled={!!request || !dirty(plan) || plan.stale}>Save</button>
								{/if}
							</div>
							{#if plan.error}<div id={`plan-${plan.plan_id}-error`} role="alert">{plan.error}</div>{/if}
							<div role="status">{busy === `plan:${plan.plan_id}` ? 'Saving…' : plan.saved ? `Saved: ${plan.enabled ? 'enabled' : 'off'}, ${plan.monthly_quota} a month.` : ''}</div>
						</fieldset>
					</form>
				{/each}
			</section>
		{/if}
	{:else if !error}
		<p role="status">Checking access…</p>
	{/if}
</main>

<style>
	section { border-top: 1px solid var(--nt-border); padding-block: var(--nt-space-3); margin-top: var(--nt-space-3); }
	form { max-width: 32rem; padding-block: var(--nt-space-2); }
	fieldset { border: 1px solid var(--nt-border); border-radius: var(--nt-radius); padding: var(--nt-space-3); }
	legend { font-weight: 600; text-transform: capitalize; padding-inline: var(--nt-space-1); }
	label { display: block; font-weight: 600; }
	.check { display: flex; align-items: center; gap: var(--nt-space-2); min-height: 44px; }
	.check label { display: inline; }
	.check input { width: 1.25rem; height: 1.25rem; }
	.controls { display: flex; flex-wrap: wrap; gap: var(--nt-space-2); margin-block: var(--nt-space-2); }
	.controls input, button { min-height: 44px; font: inherit; }
	.controls input {
		width: 8rem;
		max-width: 100%;
		padding-inline: var(--nt-space-2);
		background: var(--nt-bg);
		color: var(--nt-fg);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}
	button { font-weight: 600; }
	button[aria-disabled='true'] { opacity: 0.65; }
	.table { overflow-x: auto; }
	table { border-collapse: collapse; width: 100%; }
	th, td { text-align: start; padding: var(--nt-space-2); border-bottom: 1px solid var(--nt-border); white-space: nowrap; }
	tbody th { font-weight: 400; }
	.num { font-variant-numeric: tabular-nums; }
	.actions { display: flex; gap: var(--nt-space-2); }
</style>
