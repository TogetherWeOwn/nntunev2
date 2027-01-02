<script lang="ts">
	import '#lib/design/page.css';
	import { onMount } from 'svelte';
	import {
		ApiError, isTrackRequestQuota, TRACK_REQUEST_QUOTA_MAX, TRACK_REQUEST_QUOTA_UNLIMITED,
		type ApiClient, type AdminTrackRequest as TrackRequest, type PlanTrackRequestFeature, type TrackRequestStatus, type TrackRequestUsage
	} from '#lib/api/client.js';
	import { listener, type ListenerOwner as Fence } from '#lib/listener/index.svelte.js';
	import { LIBRARY_AUTH_TRANSITION_KEY } from '#lib/library/cache.js';
	import { TRACK_REQUEST_STATUS_LABELS, uploadInstead, wantedLabel } from '#lib/trackRequests.js';
	import AlbumUpload from '#lib/admin-albums/AlbumUpload.svelte';
	import OwnerPlans from '#lib/billing/OwnerPlans.svelte';

	type Plan = PlanTrackRequestFeature & { draftEnabled: boolean; draft: string; error: string; saved: boolean; stale: boolean };
	const unavailable = 'Track requests are unavailable. Reload this page to check access again.';
	const reauth = 'Sign out and sign in again, then reopen this page to make changes.';
	const sessionChanged = 'Your session changed. Reload this page to continue.';
	const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' });
	const periodFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeZone: 'UTC' });
	const UNLIMITED = String(TRACK_REQUEST_QUOTA_UNLIMITED);
	let owner: Fence | undefined;
	let queue = $state.raw<TrackRequest[] | null>(null);
	let binding: string | undefined;
	let unsettled = $state.raw<string[]>([]);
	let plans = $state<Plan[]>([]);
	let request = $state<AbortController>();
	let answered: Promise<void> | undefined;
	let busy = $state('');
	let notice = $state('');
	let queueError = $state('');
	let plansError = $state('');
	let memberId = $state('');
	let usage = $state.raw<TrackRequestUsage | null>(null);
	let usageError = $state('');
	let error = $state('');
	let heading: HTMLHeadingElement;
	let albumFor = $state('');
	let publishing = $state(false);

	function uploadFor(row: TrackRequest) {
		if (publishing || unsettled.includes(row.id)) return;
		albumFor = row.id;
		requestAnimationFrame(() => document.getElementById('album-heading')?.focus());
	}

	function clear(message = unavailable) {
		if (queue && heading?.parentElement?.contains(document.activeElement)) heading.focus();
		request?.abort();
		request = undefined;
		busy = notice = queueError = plansError = usageError = memberId = '';
		usage = null;
		owner = activeOwner = binding = undefined;
		queue = null;
		unsettled = [];
		plans = [];
		error = message;
	}

	function denied(cause: unknown): boolean {
		if (!(cause instanceof ApiError)) return false;
		if (cause.code === 'reauth_required') return clear(reauth), true;
		if ([401, 403, 404].includes(cause.status)) return clear(), true;
		if (cause.status === 412) return clear(sessionChanged), true;
		return false;
	}

	function sameSession(read: { binding: string }): boolean {
		if (read.binding === binding) return true;
		clear(sessionChanged);
		return false;
	}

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

	let activeOwner: Fence | undefined;

	onMount(() => {
		const offSwitch = listener.onSwitch((reason, retired) => {
			if (reason !== 'expired' || (retired && retired === activeOwner)) clear();
		});
		void load();
		return () => { offSwitch(); clear(); };
	});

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
		// One call at a time. What the owner presses is refused while another is out; a read that follows a change waits its turn.
		while (request) await answered;
		if (owner !== fence) return;
		const attempt = new AbortController();
		request = attempt;
		let settle = () => {};
		answered = new Promise((resolve) => { settle = resolve; });
		try {
			const guard = fence ?? await listener.acquire(attempt.signal);
			if (guard && !attempt.signal.aborted) activeOwner = guard;
			const sent = guard && await guard.session.run(() => attempt.signal.aborted ? undefined : {
				result: send(guard.boundApi(binding, ''), attempt.signal)
					.then((value) => () => apply(value, guard), (cause) => () => fail(cause))
			});
			const publish = sent && await sent.result;
			if (attempt.signal.aborted) return;
			const applied = publish && await guard?.session.run(() => {
				if (!attempt.signal.aborted) publish();
				return true;
			});
			if (!applied && !attempt.signal.aborted) clear();
		} finally {
			if (request === attempt) { request = undefined; busy = ''; }
			settle();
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

	const parseDraft = (draft: string) => /^(-1|[0-9]+)$/.test(draft) ? Number(draft) : NaN;
	const isFree = (plan: Plan) => plan.plan_id === 'free';
	const dirty = (plan: Plan) => plan.draftEnabled !== plan.enabled || parseDraft(plan.draft) !== (plan.monthly_quota ?? 0);
	const locked = (plan: Plan) => busy === `plan:${plan.plan_id}` || plan.stale;

	async function savePlan(event: SubmitEvent, plan: Plan) {
		event.preventDefault();
		if (request || !owner || isFree(plan) || plan.stale) return;
		const quota = parseDraft(plan.draft);
		if (!isTrackRequestQuota(quota)) {
			plan.error = `Enter a whole number from 0 to ${TRACK_REQUEST_QUOTA_MAX}, or choose unlimited.`;
			return;
		}
		if (!dirty(plan)) return;
		const fence = owner;
		plan.error = plansError = '';
		plan.saved = false;
		busy = `plan:${plan.plan_id}`;
		const enabled = plan.draftEnabled;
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

	async function lookup(event: SubmitEvent) {
		event.preventDefault();
		const id = memberId.trim();
		if (request || !owner || !id) return;
		usage = null;
		usageError = '';
		await run(owner, (client, signal) => client.readAdminTrackRequestUsage(id, signal), (read) => { usage = read; }, (cause) => {
			if (denied(cause)) return;
			usageError = cause instanceof TypeError || (cause instanceof ApiError && cause.status === 422)
				? 'No member has that ID.' : 'Couldn’t read usage. Try again.';
		});
	}

	const actions: { status: TrackRequestStatus; label: string; when: TrackRequestStatus[] }[] = [
		{ status: 'fulfilled', label: 'Fulfil', when: ['open'] },
		{ status: 'declined', label: 'Decline', when: ['open'] },
		{ status: 'open', label: 'Reopen', when: ['fulfilled', 'declined'] }
	];
</script>

<svelte:window onpagehide={() => clear()} onpageshow={({ persisted }) => { if (persisted) { clear(''); void load(); } }} onstorage={({ key }) => { if (key === LIBRARY_AUTH_TRANSITION_KEY) clear(); }} />
<svelte:head><title>NNTune — Track requests</title></svelte:head>

<main class="nt-page nt-page--wide" id="main-content">
	<h1 class="nt-workbench-title" tabindex="-1" bind:this={heading}>Track requests</h1>
	{#if error}<p role="alert">{error}</p>{/if}
	{#if queue}
		<section aria-labelledby="queue-heading">
			<h2 class="nt-workbench-heading" id="queue-heading">Queue</h2>
			<p>Open requests come first, most supported first. A request is fulfilled automatically when its music reaches the shared library. A song request waits for every edition its members chose.</p>
			<div role="status">{busy && !busy.startsWith('plan:') ? 'Saving…' : notice}</div>
			{#if queueError}<p role="alert">{queueError}</p>{/if}
			{#if queue.length}
				<!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users need to scroll the table.) -->
				<div class="nt-table-wrap" tabindex="0" role="region" aria-labelledby="queue-caption">
					<table class="nt-table">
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
								{@const song = row.status === 'open' && row.kind === 'recording'}
								<tr>
									<th scope="row">{row.title}</th>
									<td>{row.artist_name ?? '—'}</td>
									<td>{row.kind === 'release' ? 'Release' : 'Track'}</td>
									<td class="nt-num">{row.supporters}</td>
									<td>{TRACK_REQUEST_STATUS_LABELS[row.status]}{row.reopened ? ' (reopened)' : ''}</td>
									<td>{dateFormat.format(row.created_at * 1000)}</td>
									<td rowspan={song || row.start_unconfirmed ? 2 : 1}>
										<div class="nt-actions">
											{#each actions.filter((action) => action.when.includes(row.status)) as action (action.status)}
												<button type="button" class="nt-button" aria-label={`${action.label}: ${row.title}`}
													aria-disabled={!!request || unsettled.includes(row.id)} onclick={() => setStatus(row, action.status)}>{action.label}</button>
											{/each}
											{#if row.status === 'open'}
												<button type="button" class="nt-button nt-button--ghost" aria-label={`Upload album: ${row.title}`}
													aria-disabled={publishing || unsettled.includes(row.id)} onclick={() => uploadFor(row)}>Upload album</button>
											{/if}
										</div>
									</td>
								</tr>
								{#if song}
									<tr>
										<td class="waiting" colspan="6">
											{#if row.wanted.length}
												Members are waiting for:
												<ul role="list" aria-label={`Wanted: ${row.title}`}>
													{#each row.wanted as choice, i (i)}<li>{wantedLabel(choice)}</li>{/each}
												</ul>
											{:else if !unsettled.includes(row.id)}Nobody is waiting for this song.{/if}
										</td>
									</tr>
								{:else if row.start_unconfirmed}
									<tr><td class="waiting" colspan="6"><p>Members are waiting for this album: {uploadInstead('it')}.</p></td></tr>
								{/if}
							{/each}
						</tbody>
					</table>
				</div>
			{:else}
				<p class="nt-empty">No requests yet.</p>
			{/if}
		</section>

		{#if plans.length}
			<section aria-labelledby="plans-heading">
				<h2 class="nt-workbench-heading" id="plans-heading">Plan features</h2>
				<p>Each paid plan can turn track requests on and set how many a member may make each billing period, or allow unlimited. Save each plan separately.</p>
				{#if plansError}<p role="alert">{plansError}</p>{/if}
				{#each plans as plan (plan.plan_id)}
					<form class="nt-panel" aria-labelledby={`plan-${plan.plan_id}-legend`} onsubmit={(event) => savePlan(event, plan)}>
						<fieldset disabled={isFree(plan)}>
							<legend id={`plan-${plan.plan_id}-legend`}>{plan.plan_id}</legend>
							{#if isFree(plan)}<p id={`plan-${plan.plan_id}-help`}>The free plan can’t request tracks.</p>{/if}
							<div class="check">
								<input id={`plan-${plan.plan_id}-enabled`} type="checkbox" bind:checked={plan.draftEnabled}
									disabled={locked(plan)} onchange={() => { plan.saved = false; }} />
								<label for={`plan-${plan.plan_id}-enabled`}>Requests enabled</label>
							</div>
							<div class="check">
								<input id={`plan-${plan.plan_id}-unlimited`} type="checkbox" checked={plan.draft === UNLIMITED}
									disabled={locked(plan)} onchange={(event) => {
										plan.draft = event.currentTarget.checked ? UNLIMITED : '0';
										plan.error = '';
										plan.saved = false;
									}} />
								<label for={`plan-${plan.plan_id}-unlimited`}>Unlimited requests</label>
							</div>
							{#if plan.draft !== UNLIMITED}
								<label class="nt-field" for={`plan-${plan.plan_id}-quota`}>Requests allowed per billing period (0–{TRACK_REQUEST_QUOTA_MAX})</label>
							{/if}
							<div class="controls">
								{#if plan.draft !== UNLIMITED}
									<input id={`plan-${plan.plan_id}-quota`} inputmode="numeric" bind:value={plan.draft}
										readonly={locked(plan)} aria-invalid={!!plan.error}
										aria-describedby={plan.error ? `plan-${plan.plan_id}-error` : undefined}
										oninput={() => { plan.error = ''; plan.saved = false; }} />
								{/if}
								{#if !isFree(plan)}
									<button class="nt-button" aria-label={`Save ${plan.plan_id}`}
										aria-disabled={!!request || !dirty(plan) || plan.stale}>Save</button>
								{/if}
							</div>
							{#if plan.error}<div id={`plan-${plan.plan_id}-error`} role="alert">{plan.error}</div>{/if}
							<div role="status">{busy === `plan:${plan.plan_id}` ? 'Saving…' : plan.saved ? `Saved: ${plan.enabled ? 'enabled' : 'off'}, ${plan.monthly_quota === TRACK_REQUEST_QUOTA_UNLIMITED ? 'unlimited requests' : `${plan.monthly_quota} per billing period`}.` : ''}</div>
						</fieldset>
					</form>
				{/each}
			</section>
		{/if}

		<section aria-labelledby="usage-heading">
			<h2 class="nt-workbench-heading" id="usage-heading">Member usage</h2>
			<p>See how many requests a member has made this billing period. Find the member ID in the invite tree. Admins and the owner are unlimited.</p>
			<form class="nt-panel" aria-labelledby="usage-heading" onsubmit={lookup}>
				<label class="nt-field" for="usage-member">Member ID</label>
				<div class="controls">
					<input id="usage-member" bind:value={memberId} autocomplete="off" spellcheck="false" />
					<button class="nt-button" aria-disabled={!!request || !memberId.trim()}>Look up</button>
				</div>
			</form>
			{#if usageError}<p role="alert">{usageError}</p>{/if}
			{#if usage}
				<dl aria-label={`Usage for ${usage.user_id}`}>
					<dt>Member</dt><dd>{usage.user_id}</dd>
					<dt>Requests used</dt><dd class="num">{usage.limit === null ? `${usage.used} (unlimited)` : `${usage.used} of ${usage.limit}`}</dd>
					<dt>Period starts</dt><dd>{periodFormat.format(usage.period_start * 1000)} UTC</dd>
					<dt>Resets</dt><dd>{periodFormat.format(usage.period_end * 1000)} UTC</dd>
				</dl>
			{/if}
		</section>

		{#key albumFor}<AlbumUpload bind:publishing request={queue.find(({ id }) => id === albumFor)} ondismiss={() => (albumFor = '')}
			onpublished={() => { if (owner) void reloadQueue(owner); }} />{/key}
	{:else if !error}
		<p role="status">Checking access…</p>
	{/if}
	<OwnerPlans />
</main>

<style>
	form { max-inline-size: 32rem; }
	fieldset { display: grid; gap: var(--nt-space-px-12); min-inline-size: 0; margin: 0; padding: 0; border: 0; }
	legend { padding: 0; font-weight: var(--nt-weight-strong); text-transform: capitalize; }
	.check { display: flex; align-items: center; gap: var(--nt-space-px-8); min-block-size: var(--nt-control); }
	.check input { inline-size: 1.25rem; block-size: 1.25rem; }
	.controls { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); }
	.controls input { inline-size: 8rem; max-inline-size: 100%; }
	button[aria-disabled='true'] { opacity: 0.65; }
	.nt-table td { white-space: nowrap; }
	.nt-table tbody th { overflow-wrap: break-word; }
	.nt-table td.waiting { vertical-align: top; white-space: normal; }
	/* The table scrolls sideways on a phone; its longest text must not. It fills the columns above it and never widens them. */
	.waiting :is(ul, p) { inline-size: 0; min-inline-size: min(100%, 100vw - 6rem); margin: 0; padding: 0; list-style: none; overflow-wrap: anywhere; }
	#usage-member { inline-size: 16rem; }
	.num { font-variant-numeric: tabular-nums; }
	dl { display: grid; grid-template-columns: max-content 1fr; gap: var(--nt-space-px-4) var(--nt-space-px-12); margin-block: var(--nt-space-px-8); }
	dt { font-weight: var(--nt-weight-strong); }
	dd { margin: 0; overflow-wrap: anywhere; }
</style>
