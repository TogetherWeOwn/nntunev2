<script lang="ts">
	import '#lib/design/page.css';
	import { onMount } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import {
		ApiClient, ApiError, INVITE_POLICY_BOUNDS, isInvitePolicyValue, isPlanStreams, PLAN_STREAMS_MAX,
		type ApiPlaybackHolder, type ApiPlaybackOverview, type InvitePolicyKey, type PlanStreams, type RippingOverview
	} from '#lib/api/client.js';
	import { observeAccountSession, type AccountSession as Fence } from '#lib/auth-fence.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import { LIBRARY_AUTH_TRANSITION_KEY } from '#lib/library/cache.js';

	const fields = [
		{ key: 'invite_member_min_paid_months', label: 'Required paid months', unit: 'months', help: 'Cumulative paid months required to issue member invites.' },
		{ key: 'invite_member_per_window', label: 'Per-window quota', unit: 'invites', help: 'Invites each member can issue per window. Zero turns off member issuance.' },
		{ key: 'invite_default_expiry_days', label: 'Default invite expiry', unit: 'days', help: 'Member invites stop working when their window ends, even if they have time left.' }
	] as const;
	type Row = (typeof fields)[number] & { confirmed: number; draft: string; error: string; saved: boolean };
	type Plan = { id: string; confirmed: number; draft: string; error: string; saved: boolean };
	const account = observeAccountSession(clear);
	const unavailable = 'Invite policy is unavailable. Reload this page to check access again.';
	const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' });
	let owner: Fence | undefined;
	let rows = $state<Row[]>([]);
	let request = $state<AbortController>();
	let saving = $state<InvitePolicyKey>();
	let writing = $state(false);
	let rippingWriting = $state(false);
	let error = $state('');
	let overview = $state.raw<ApiPlaybackOverview | null>(null);
	let ripping = $state.raw<RippingOverview | null>(null);
	let plans = $state<Plan[]>([]);
	let savingPlan = $state('');
	let plansError = $state('');
	let notice = $state('');
	let playbackError = $state('');
	let rippingNotice = $state('');
	let rippingError = $state('');
	let heading: HTMLHeadingElement;

	function clear(message = unavailable) {
		if (rows.length && heading?.parentElement?.contains(document.activeElement)) heading.focus();
		request?.abort();
		request = saving = undefined;
		owner = undefined;
		rows = [];
		plans = [];
		savingPlan = plansError = '';
		overview = ripping = null;
		notice = playbackError = rippingNotice = rippingError = '';
		error = message;
	}

	function denied(cause: unknown): boolean {
		if (!(cause instanceof ApiError)) return false;
		if (cause.code === 'reauth_required') return clear('Sign out and sign in again, then reopen this page to make changes.'), true;
		if ([401, 403, 404].includes(cause.status)) return clear(), true;
		return false;
	}

	onMount(() => {
		const unsubscribe = subscribeLocalAuthTransition(() => clear());
		void (async () => {
			await run(undefined, (client, signal) => client.readInvitePolicy(signal), (policy, fence) => {
				owner = fence;
				rows = fields.map((field) => ({ ...field, confirmed: policy[field.key], draft: String(policy[field.key]), error: '', saved: false }));
			}, () => clear());
			if (owner) await readPlans(owner);
			if (owner) await readPlayback(owner);
			if (owner) await readRipping(owner);
		})();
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
				result: send(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner: guard } }), attempt.signal)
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
			if (request === attempt) request = saving = undefined;
		}
	}

	const parseDraft = (draft: string) => /^[0-9]+$/.test(draft) ? Number(draft) : NaN;

	function save(event: SubmitEvent, row: Row) {
		event.preventDefault();
		if (request || !owner) return;
		const { key, draft } = row;
		const value = parseDraft(draft);
		if (!isInvitePolicyValue(key, value)) {
			const [min, max] = INVITE_POLICY_BOUNDS[key];
			row.error = `Enter a whole number from ${min} to ${max}.`;
			return;
		}
		if (value === row.confirmed) return;
		row.error = '';
		row.saved = false;
		saving = key;
		void run(owner, (client, signal) => client.writeInvitePolicy(key, value, signal), (confirmed) => {
			row.confirmed = confirmed;
			row.draft = String(confirmed);
			row.saved = true;
		}, (cause) => {
			if (denied(cause)) return;
			if (cause instanceof ApiError && cause.status === 422) {
				row.error = 'The server rejected this value. Check the allowed range before saving again.';
				return;
			}
			clear('The server didn’t confirm the change. Reload and check the current value before trying again.');
		});
	}

	/** A limit typed but not saved stays, unless that plan's own limit changed. */
	function showPlans(read: PlanStreams[]) {
		plans = read.map(({ plan_id: id, max_concurrent_streams: confirmed }) => {
			const old = plans.find((plan) => plan.id === id && plan.confirmed === confirmed);
			return old ?? { id, confirmed, draft: String(confirmed), error: '', saved: false };
		});
	}

	const readPlans = (fence: Fence) => run(fence, (client, signal) => client.readPlanStreams(signal), showPlans,
		(cause) => { if (!denied(cause)) plansError = 'Couldn’t read the plans. Reload to see their current limits.'; });

	async function savePlan(event: SubmitEvent, plan: Plan) {
		event.preventDefault();
		if (savingPlan || request || !owner) return;
		const value = parseDraft(plan.draft);
		if (!isPlanStreams(value)) {
			plan.error = `Enter a whole number from 1 to ${PLAN_STREAMS_MAX}.`;
			return;
		}
		if (value === plan.confirmed) return;
		const fence = owner;
		let unsettled = false;
		plan.error = plansError = '';
		plan.saved = false;
		savingPlan = plan.id;
		await run(fence, (client, signal) => client.writePlanStreams(plan.id, value, plan.confirmed, signal), (confirmed) => {
			plan.confirmed = confirmed;
			plan.draft = String(confirmed);
			plan.saved = true;
		}, (cause) => {
			if (denied(cause)) return;
			if (cause instanceof ApiError && cause.status === 422) {
				plan.error = 'The server rejected this value. Check the allowed range before saving again.';
				return;
			}
			unsettled = true;
			plansError = cause instanceof ApiError && cause.status === 409
				? `The ${plan.id} plan wasn’t saved: its limit changed elsewhere. Check it before saving again.`
				: 'The server didn’t confirm the change. Check the current limits before trying again.';
		});
		savingPlan = '';
		if (unsettled && owner === fence) await readPlans(fence);
	}

	const readPlayback = (fence: Fence) => run(fence, (client, signal) => client.readApiPlayback(signal), (read) => { overview = read; },
		(cause) => { if (!denied(cause)) playbackError = 'Couldn’t read API playback. Reload to see current approvals.'; });

	async function writePlayback(send: (client: ApiClient, signal: AbortSignal) => Promise<unknown>, done: string) {
		if (writing || request || !owner) return;
		const fence = owner;
		notice = playbackError = '';
		writing = true;
		await run(fence, send, () => { notice = done; }, (cause) => {
			if (!denied(cause)) playbackError = 'The server didn’t confirm the change. Check the list before trying again.';
		});
		writing = false;
		if (owner === fence) await readPlayback(fence);
	}

	const readRipping = (fence: Fence) => run(fence, (client, signal) => client.readRippingSuspects(signal), (read) => { ripping = read; },
		(cause) => { if (!denied(cause)) rippingError = 'Couldn’t read the ripping detector. Reload to see current suspects.'; });

	async function setDetector(on: boolean) {
		if (rippingWriting || request || !owner) return;
		const fence = owner;
		rippingNotice = rippingError = '';
		rippingWriting = true;
		await run(fence, (client, signal) => client.setRippingDetector(on, signal),
			() => { rippingNotice = on ? 'The detector is now recording, within a minute.' : 'The detector stopped recording.'; },
			(cause) => { if (!denied(cause)) rippingError = 'The server didn’t confirm the change. Check the status before trying again.'; });
		rippingWriting = false;
		if (owner === fence) await readRipping(fence);
	}

	const setSwitch = (on: boolean) => writePlayback((client, signal) => client.setApiPlaybackSwitch(on, signal),
		on ? 'Approval is now required for API playback.' : 'API playback no longer needs approval.');
	const setApproval = (row: ApiPlaybackHolder, approved: boolean) =>
		writePlayback((client, signal) => client.setApiPlaybackApproval(row.user_id, approved, signal),
			`${row.user_id} is now ${approved ? 'approved' : 'not approved'}.`);
</script>

<svelte:window onpagehide={() => clear()} onstorage={({ key }) => { if (key === LIBRARY_AUTH_TRANSITION_KEY) clear(); }} />
<svelte:head><title>NNTune — Admin policy</title></svelte:head>

<main class="nt-page nt-page--wide" id="main-content">
	<h1 class="nt-workbench-title" tabindex="-1" bind:this={heading}>Admin policy</h1>
	{#if error}<p role="alert">{error}</p>{/if}
	{#if rows.length}
		<section aria-labelledby="invites-heading">
			<h2 class="nt-workbench-heading" id="invites-heading">Invites</h2>
			<p><a href="/admin/invite-windows">Invite windows</a></p>
			<p>Save each setting separately.</p>
			{#each rows as row (row.key)}
				{@const [min, max] = INVITE_POLICY_BOUNDS[row.key]}
				<form class="nt-panel" aria-labelledby={`${row.key}-label`} onsubmit={(event) => save(event, row)}>
					<label class="nt-field" id={`${row.key}-label`} for={row.key}>{row.label} ({row.unit})</label>
					<div id={`${row.key}-help`}>{row.help} Range: {min}–{max}.</div>
					<div class="controls">
						<input id={row.key} inputmode="numeric" bind:value={row.draft} readonly={saving === row.key}
							aria-describedby={`${row.key}-help${row.error ? ` ${row.key}-error` : ''}`}
							aria-invalid={!!row.error} oninput={() => { row.error = ''; row.saved = false; }} />
						<button class="nt-button" aria-label={`Save ${row.label.toLowerCase()}`}
							aria-disabled={!!request || parseDraft(row.draft) === row.confirmed}>Save</button>
					</div>
					{#if row.error}<div id={`${row.key}-error`} role="alert">{row.error}</div>{/if}
					<div role="status">{saving === row.key ? 'Saving…' : row.saved ? `Saved ${row.confirmed} ${row.unit}.` : ''}</div>
				</form>
			{/each}
		</section>

		<section aria-labelledby="devices-heading">
			<h2 class="nt-workbench-heading" id="devices-heading">Devices per plan</h2>
			<p>
				How many of a member’s devices may play at once. A new limit counts from the next song that starts. If you lower it,
				songs that already play go on to their end. A music bot’s own limit is separate and doesn’t change here.
			</p>
			{#if plansError}<p role="alert">{plansError}</p>{/if}
			{#each plans as plan (plan.id)}
				<form class="nt-panel" aria-labelledby={`devices-${plan.id}-label`} onsubmit={(event) => savePlan(event, plan)}>
					<label class="nt-field plan" id={`devices-${plan.id}-label`} for={`devices-${plan.id}`}>{plan.id} (devices)</label>
					<div class="controls">
						<input id={`devices-${plan.id}`} inputmode="numeric" bind:value={plan.draft} readonly={savingPlan === plan.id}
							aria-describedby={plan.error ? `devices-${plan.id}-error` : undefined}
							aria-invalid={!!plan.error} oninput={() => { plan.error = ''; plan.saved = false; }} />
						<button class="nt-button" aria-label={`Save devices for ${plan.id}`}
							aria-disabled={!!request || !!savingPlan || parseDraft(plan.draft) === plan.confirmed}>Save</button>
					</div>
					{#if plan.error}<div id={`devices-${plan.id}-error`} role="alert">{plan.error}</div>{/if}
					<div role="status">{savingPlan === plan.id ? 'Saving…' : plan.saved ? `Saved ${plan.confirmed} ${plan.confirmed === 1 ? 'device' : 'devices'}.` : ''}</div>
				</form>
			{:else}
				{#if !plansError}<p role="status">Checking plans…</p>{/if}
			{/each}
		</section>

		<section aria-labelledby="playback-heading">
			<h2 class="nt-workbench-heading" id="playback-heading">API playback</h2>
			{#if playbackError}<p role="alert">{playbackError}</p>{/if}
			{#if overview}
				<p>
					{#if overview.switch}
						Approval is required. A member’s API key starts plays only after you approve that member. Plays already running finish.
					{:else}
						Approval is not required. Every member’s API key can start plays.
					{/if}
				</p>
				<p>
					{overview.holders_total} with API keys or approvals, {overview.approved_total} approved,
					{overview.would_lose_total} {overview.switch ? 'refused' : 'would be refused if you turn approval on'}.
				</p>
				<button type="button" class="nt-button" aria-disabled={!!request} onclick={() => setSwitch(!overview?.switch)}>
					{overview.switch ? 'Stop requiring approval' : 'Require approval'}
				</button>
				<div role="status">{writing ? 'Saving…' : notice}</div>

				<h3 class="nt-workbench-heading" id="holders-heading">Members</h3>
				{#if overview.holders.length}
					<!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users need to scroll the table.) -->
					<div class="nt-table-wrap" tabindex="0" role="region" aria-labelledby="holders-caption">
						<table class="nt-table">
							<caption id="holders-caption" class="nt-visually-hidden">Members with API keys or approvals</caption>
							<thead>
								<tr>
									<th scope="col">Member ID</th><th scope="col">Active keys</th><th scope="col">Last used</th>
									<th scope="col">Status</th><th scope="col">Action</th>
								</tr>
							</thead>
							<tbody>
								{#each overview.holders as row (row.user_id)}
									<tr>
										<th scope="row">{row.user_id}</th>
										<td class="nt-num">{row.keys}</td>
										<td>{row.last_used_at === null ? '—' : dateFormat.format(row.last_used_at * 1000)}</td>
										<td>{row.approved ? 'Approved' : 'Not approved'}</td>
										<td>
											<button type="button" class="nt-button" aria-label={`${row.approved ? 'Revoke' : 'Approve'}: ${row.user_id}`}
												aria-disabled={!!request} onclick={() => setApproval(row, !row.approved)}>{row.approved ? 'Revoke' : 'Approve'}</button>
										</td>
									</tr>
								{/each}
							</tbody>
						</table>
					</div>
					{#if overview.holders_total > overview.holders.length}
						<p>Showing {overview.holders.length} of {overview.holders_total}.</p>
					{/if}
				{:else}
					<p class="nt-empty">No member has an API key or an approval.</p>
				{/if}
			{:else if !playbackError}
				<p role="status">Checking API playback…</p>
			{/if}
		</section>

		<section aria-labelledby="ripping-heading">
			<h2 class="nt-workbench-heading" id="ripping-heading">Ripping detector</h2>
			{#if rippingError}<p role="alert">{rippingError}</p>{/if}
			{#if ripping}
				<p>
					{#if ripping.enabled}
						The detector is recording each play’s timing, seeks and network. It only records and lists; it never changes an account.
					{:else}
						The detector is off. Nothing is recorded, and the list below shows what was recorded earlier.
					{/if}
				</p>
				<button type="button" class="nt-button" aria-disabled={!!request} onclick={() => setDetector(!ripping?.enabled)}>
					{ripping.enabled ? 'Stop recording' : 'Start recording'}
				</button>
				<div role="status">{rippingWriting ? 'Saving…' : rippingNotice}</div>

				<h3 class="nt-workbench-heading" id="suspects-heading">Suspects, last {ripping.window_days} days</h3>
				{#if ripping.suspects.length}
					<!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users need to scroll the table.) -->
					<div class="nt-table-wrap" tabindex="0" role="region" aria-labelledby="suspects-caption">
						<table class="nt-table">
							<caption id="suspects-caption" class="nt-visually-hidden">Members whose listening shows a ripping pattern</caption>
							<thead>
								<tr><th scope="col">Member ID</th><th scope="col">Strength</th><th scope="col">Plays</th><th scope="col">Hours</th><th scope="col">Why</th></tr>
							</thead>
							<tbody>
								{#each ripping.suspects as row (row.user_id)}
									<tr>
										<th scope="row">{row.user_id}</th>
										<td>{row.strong ? 'Strong' : 'Weak'}</td>
										<td class="nt-num">{row.plays}</td>
										<td class="nt-num">{row.hours}</td>
										<td class="why">
											<ul>{#each row.findings as finding (finding.pattern)}<li>{finding.detail}</li>{/each}</ul>
										</td>
									</tr>
								{/each}
							</tbody>
						</table>
					</div>
					{#if ripping.truncated}<p>The list covers only the most recent plays.</p>{/if}
				{:else}
					<p class="nt-empty">No member shows a pattern.</p>
				{/if}
			{:else if !rippingError}
				<p role="status">Checking the ripping detector…</p>
			{/if}
		</section>
	{:else if !error}
		<p role="status">Checking access…</p>
	{/if}
</main>

<style>
	form { max-inline-size: 32rem; }
	.plan { text-transform: capitalize; }
	.controls { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); }
	.controls input { inline-size: 8rem; max-inline-size: 100%; }
	button[aria-disabled='true'] { opacity: 0.65; }
	td.why { min-inline-size: 16rem; }
	td ul { margin: 0; padding-inline-start: var(--nt-space-px-16, 1rem); }
</style>
