<script lang="ts">
	import '#lib/design/signed-in.css';
	import Icon from '#lib/design/Icon.svelte';
	import { onMount, tick, untrack } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import {
		ApiClient, ApiError, isTrackRequestQuery, TRACK_REQUEST_QUERY_BOUNDS,
		type RequestFulfilment, type TrackRequest, type TrackRequestKind, type TrackRequestRelease, type TrackRequestReleaseHit,
		type TrackRequestState, type TrackRequestSummary
	} from '#lib/api/client.js';
	import { observeAccountSession, type AccountSession as Fence } from '#lib/auth-fence.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import { nextUtcMonthStart, TRACK_REQUESTS_DIMENSION, withdrawPaywall } from '#lib/billing/planLimit.js';
	import { LIBRARY_AUTH_TRANSITION_KEY } from '#lib/library/cache.js';
	import {
		formatTrackDuration, markRequested, noticeMessage, noticePlayHref, quotaSpent, quotaSummary, spentMessage,
		trackRequestAction, trackRequestHint,
		TRACK_REQUEST_PROGRESS_LABELS, TRACK_REQUEST_STATUS_LABELS
	} from '#lib/trackRequests.js';

	const account = observeAccountSession(clear);
	const unavailable = 'Track requests aren’t available right now.';
	const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' });
	const [queryMin, queryMax] = TRACK_REQUEST_QUERY_BOUNDS;
	const queryRule = `Enter ${queryMin} to ${queryMax} characters, including at least ${queryMin} letters or digits in a row.`;
	const refreshFailed = 'Requested. Couldn’t refresh the release; try again shortly.';
	const fulfilmentLabels: Record<RequestFulfilment['state'], string> = {
		queued: 'Queued', matching: 'Matching with MusicBrainz', needs_review: 'Match needs review',
		fetching: 'Fetching', pulling: 'Downloading', ingesting: 'Adding to library',
		failed: 'Failed', playable: 'Available'
	};
	const sessionChanged = 'Your session changed. Reload this page to continue.';
	let owner: Fence | undefined;
	/** The session every track-request call is bound to, read before the first summary. */
	let binding: string | undefined;
	/** `restart` reloads after a 412; `restarted` stays set until that reload shows a summary. */
	let restart = false, restarted = false, resetTried = 0;
	let summary = $state.raw<TrackRequestSummary | null>(null);
	let request = $state<AbortController>();
	let error = $state('');
	let signedOut = $state(false);
	let query = $state('');
	let queryError = $state('');
	let results = $state.raw<TrackRequestReleaseHit[] | null>(null);
	let release = $state.raw<TrackRequestRelease | null>(null);
	let notice = $state('');
	let actionError = $state('');
	let limitHit = $state(false);
	let heading: HTMLHeadingElement;
	let queryInput = $state<HTMLInputElement>();
	let releaseHeading = $state<HTMLHeadingElement>();
	let opener = '';

	const spent = $derived(limitHit || quotaSpent(summary?.quota ?? null));
	const spentText = $derived(spentMessage(summary?.quota ?? null, nextUtcMonthStart()));

	function clear(message = unavailable, signIn = false) {
		if (summary && heading?.parentElement?.contains(document.activeElement)) heading.focus();
		request?.abort();
		request = undefined;
		owner = binding = undefined;
		restart = false;
		summary = results = release = null;
		notice = actionError = queryError = query = opener = '';
		limitHit = false;
		withdrawPaywall(TRACK_REQUESTS_DIMENSION);
		signedOut = signIn;
		error = message;
	}

	/** Failures that end the page: sign-in, switch-off, account deletion. */
	function fatal(cause: unknown): boolean {
		if (!(cause instanceof ApiError)) return false;
		if (cause.status === 401) return clear('Sign in to request missing tracks.', true), true;
		if (cause.code === 'account_deleting') return clear('Track requests are unavailable while your account is scheduled for deletion.'), true;
		if (cause.code === 'reauth_required') return clear('Sign out and sign in again, then reopen this page.'), true;
		if (cause.status === 412) return invalidate(), true;
		return false;
	}

	/** The server saw another session: drop every account view and the quota prompt, then reread once. */
	function invalidate() {
		withdrawPaywall();
		if (restarted) return clear(sessionChanged);
		clear('');
		restart = restarted = true;
	}

	// A spent month unlocks at `resets_at`: refresh then while the tab is visible, and again on its return.
	$effect(() => {
		const at = (summary?.quota?.resets_at ?? 0) * 1000;
		let timer: ReturnType<typeof setTimeout> | undefined;
		const check = () => untrack(() => {
			clearTimeout(timer);
			if (!at || document.visibilityState !== 'visible') return;
			// Retry at most once a minute while the server still reports the passed reset.
			const wait = Math.max(at - Date.now(), resetTried + 60_000 - Date.now());
			if (wait > 0 || request || !owner) return void (timer = setTimeout(check, Math.min(Math.max(wait, 1_000), 2 ** 31 - 1)));
			resetTried = Date.now();
			void load(owner, check);
		});
		check();
		document.addEventListener('visibilitychange', check);
		return () => { clearTimeout(timer); document.removeEventListener('visibilitychange', check); };
	});

	onMount(() => {
		const unsubscribe = subscribeLocalAuthTransition(() => clear());
		void load(undefined);
		return () => { account.dispose(); unsubscribe(); clear(); };
	});

	/**
	 * Read the session binding if none is held, then the summary under it. A 404 means the
	 * feature is switched off and clears the page; with `kept`, other failures call it instead
	 * of clearing. A summary read under another session invalidates every account view.
	 */
	async function load(fence: Fence | undefined, kept?: () => void) {
		const fail = (cause: unknown) => {
			if (fatal(cause)) return;
			if (cause instanceof ApiError && cause.status === 404) return clear();
			if (kept) return kept();
			clear('Couldn’t load your track requests. Reload to try again.');
		};
		if (!binding) {
			await run(fence, (client, signal) => client.readSessionBinding(signal), (value, guard) => {
				binding = value;
				fence = guard;
			}, fail);
			if (!binding) return;
		}
		const expected = binding;
		await run(fence, (client, signal) => client.readTrackRequests(signal), (data, guard) => {
			if (binding !== expected || data.binding !== expected) return invalidate();
			owner = guard;
			// Allowance is back (the monthly reset): withdraw the refusal and the paywall a 402 showed.
			if (limitHit && !quotaSpent(data.quota)) { limitHit = false; withdrawPaywall(TRACK_REQUESTS_DIMENSION); if (actionError === spentText) actionError = ''; }
			summary = data;
			restarted = false;
		}, fail);
	}

	/** A 404, a transport failure with no status or the request deadline may mean the feature was switched off. */
	const needsRecheck = (cause: unknown) => cause instanceof TypeError ||
		(cause instanceof ApiError && (cause.status === 404 || !cause.status || cause.code === 'request_timeout'));

	/** After an item 404 or transport failure, check whether the feature was switched off; a failed check hides the page too. */
	async function recheck(fence: Fence) {
		if (owner === fence) await load(fence);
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
				result: send(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner: guard, binding } }), attempt.signal)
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
			if (request === attempt) request = undefined;
			if (restart) {
				restart = false;
				void load(undefined);
			}
		}
	}

	/** Shared handling for search, release and create failures that keep the page. */
	function inlineFailure(cause: unknown, fallback: string) {
		if (fatal(cause)) return;
		if (cause instanceof ApiError) {
			// A plan disabled or lapsed mid-session: show the paid-plan state.
			if (cause.status === 403 && cause.code === 'forbidden' && summary) {
				summary = { ...summary, eligible: false, quota: null };
				results = release = null;
				limitHit = false;
				return void (notice = '');
			}
			if (cause.status === 429) return void (actionError = 'Too many requests at once. Wait a minute, then try again.');
		}
		actionError = fallback;
	}

	async function search(event: SubmitEvent) {
		event.preventDefault();
		if (request || !owner) return;
		const fence = owner;
		const text = query.trim();
		if (!isTrackRequestQuery(text)) {
			queryError = queryRule;
			// Focus the field after a failed submit so its error is announced with it.
			return void queryInput?.focus();
		}
		queryError = actionError = notice = '';
		let check = false;
		await run(fence, (client, signal) => client.searchTrackRequestReleases(text, signal), (rows) => {
			results = rows;
			release = null;
		}, (cause) => {
			if (cause instanceof ApiError && cause.status === 422) return void (queryError = queryRule);
			check = needsRecheck(cause);
			inlineFailure(cause, 'Search didn’t finish. Try again.');
		});
		if (check) await recheck(fence);
	}

	/**
	 * Open a release from the results, or with `focus` false refresh the one shown after a request.
	 * A refresh applies only while that release is still open, and reports `failed` when non-empty.
	 */
	async function openRelease(hit: TrackRequestReleaseHit, focus = true, failed = '') {
		if (request || !owner) return;
		const fence = owner;
		if (focus) {
			actionError = notice = '';
			opener = hit.mbid;
		}
		let check = false;
		await run(fence, (client, signal) => client.readTrackRequestRelease(hit.mbid, signal), async (data) => {
			if (!focus && release?.release.mbid !== hit.mbid) return;
			release = data;
			if (focus) {
				await tick();
				releaseHeading?.focus();
			}
		}, (cause) => {
			check = needsRecheck(cause);
			// A failed refresh never reverts the request already confirmed on screen.
			if (!focus) return void (fatal(cause) || (failed && (actionError = failed)));
			if (cause instanceof ApiError && cause.status === 404) return void (actionError = 'That release is no longer in the catalogue.');
			inlineFailure(cause, 'Couldn’t open that release. Try again.');
		});
		if (check) await recheck(fence);
	}

	/** Close the release and return focus to the result that opened it. */
	async function backToResults() {
		release = null;
		await tick();
		const button = opener ? document.getElementById(`result-${opener}`) : null;
		(button ?? queryInput)?.focus();
	}

	async function ask(kind: TrackRequestKind, mbid: string, title: string, state: TrackRequestState) {
		if (request || !owner || !release) return;
		if (spent && trackRequestAction(state) !== 'requested') {
			actionError = spentText;
			return;
		}
		actionError = notice = '';
		const fence = owner;
		const shown = release.release;
		// Only a confirmed write may report "Requested"; failures keep their own message.
		let confirmed = false, check = false;
		await run(fence, (client, signal) => client.createTrackRequest(kind, mbid, signal), (created) => {
			confirmed = true;
			if (release?.release.mbid === shown.mbid) release = markRequested(release, { id: created.id, kind, mbid });
			notice = created.outcome === 'created' ? `Requested “${title}”.`
				: created.outcome === 'joined' ? `Added your vote for “${title}”.` : `You’ve already requested “${title}”.`;
		}, (cause) => {
			check = needsRecheck(cause);
			if (cause instanceof ApiError) {
				if (cause.status === 402 && cause.code === 'plan_limit_exceeded') {
					limitHit = true;
					return void (actionError = spentText);
				}
				if (cause.status === 409 && cause.code === 'conflict') return void (actionError = cause.message === 'an earlier shared request is still open'
					? 'An earlier shared request is still open.' : cause.message === 'could not find this one'
					? `Couldn’t find “${title}”. No request was used.` : `“${title}” is already available to play.`);
				if (cause.status === 404) return void (actionError = 'That item is no longer in the catalogue.');
			}
			inlineFailure(cause, 'The request wasn’t confirmed. Check “Your requests” before trying again.');
		});
		// Refresh quota and your list, then the release's states if it is still open; never resend the write.
		// The summary refresh also clears the page when the feature was switched off.
		if (owner !== fence) return;
		await load(fence, check ? undefined : () => { if (confirmed) actionError = refreshFailed; });
		if (owner === fence && summary?.eligible && release?.release.mbid === shown.mbid)
			await openRelease(shown, false, confirmed ? refreshFailed : '');
	}

	async function retryRequest(row: TrackRequest) {
		const version = row.fulfilment?.retry_version;
		if (request || !owner || version == null) return;
		const fence = owner;
		actionError = notice = '';
		await run(fence, (client, signal) => client.retryTrackRequest(row.id, version, signal), () => {
			notice = `Queued “${row.title}” again.`;
		}, (cause) => inlineFailure(cause, 'Couldn’t retry this request.'));
		await recheck(fence);
		if (owner === fence && document.activeElement === document.body) {
			document.getElementById('mine-heading')?.focus();
		}
	}

	/** Clear one update; the list shrinks here, and the next read refreshes the allowance. */
	async function dismissNotice(id: string) {
		if (request || !owner || !summary) return;
		actionError = '';
		await run(owner, (client, signal) => client.dismissTrackRequestNotice(id, signal), () => {
			if (summary) summary = { ...summary, notices: summary.notices.filter((item) => item.request_id !== id) };
		}, (cause) => inlineFailure(cause, 'Couldn’t clear this update.'));
		if (actionError) await recheck(owner);
		if (document.activeElement === document.body) document.getElementById('mine-heading')?.focus();
	}
</script>

<svelte:window onpagehide={() => clear()} onpageshow={({ persisted }) => { if (persisted) { clear(''); void load(undefined); } }} onstorage={({ key }) => { if (key === LIBRARY_AUTH_TRANSITION_KEY) clear(); }} />
<svelte:head><title>NNTune — Track requests</title></svelte:head>

{#snippet action(kind: TrackRequestKind, mbid: string, title: string, state: TrackRequestState)}
	{@const next = trackRequestAction(state)}
	{@const hint = trackRequestHint(state)}
	{#if next === 'available'}
		<span class="state">Available</span>
	{:else if next === 'requested'}
		<span class="state">Requested</span>
	{:else}
		<span class="request">
			{#if hint}<span class="hint">{hint}</span>{/if}
			<button type="button" class="nt-button" aria-label={`Request: ${title}`}
				aria-disabled={!!request || spent} aria-describedby={spent ? 'quota-spent' : undefined}
				onclick={() => ask(kind, mbid, title, state)}>Request</button>
		</span>
	{/if}
{/snippet}

<main class="nt-workbench-page nt-signed-page nt-signed-page--compact">
	<h1 class="nt-workbench-title" tabindex="-1" bind:this={heading}>Track requests</h1>
	{#if error}
		<p role="alert">{error}</p>
		{#if signedOut}<p><a href="/login">Log in</a></p>{/if}
	{:else if !summary}
		<p role="status">Loading…</p>
	{:else if !summary.eligible}
		<p role="status">Requesting missing tracks needs a paid plan. <a href="/pricing">See plans</a></p>
	{:else if summary.quota}
		<p>Request a missing track or release to add it to your library.</p>
		<p>{quotaSummary(summary.quota)}</p>
		{#if spent}<p id="quota-spent" role="status">{spentText}</p>{/if}

		<search>
			<form aria-labelledby="search-label" onsubmit={search}>
				<label id="search-label" for="release-query">Search releases by title or artist</label>
				<div class="controls">
					<input id="release-query" name="query" type="search" required minlength={queryMin}
						autocomplete="off" bind:value={query} bind:this={queryInput} aria-invalid={!!queryError}
						aria-describedby={queryError ? 'release-query-error' : undefined} oninput={() => { queryError = ''; }} />
					<button class="nt-button" aria-disabled={!!request}>Search</button>
				</div>
				{#if queryError}<div id="release-query-error" role="alert">{queryError}</div>{/if}
			</form>
		</search>

		<div role="status">{request ? 'Working…' : notice}</div>
		{#if actionError}<p role="alert">{actionError}</p>{/if}

		{#if release}
			<section aria-labelledby="release-heading">
				<h2 class="nt-workbench-heading release-heading" id="release-heading" tabindex="-1" bind:this={releaseHeading}>
					<Icon name="disc-3" size={24} />{release.release.title}
				</h2>
				<p>{release.release.artist_name ?? 'Unknown artist'}{release.release.year ? ` · ${release.release.year}` : ''}</p>
				<div class="row">
					<span>Whole release</span>
					{@render action('release', release.release.mbid, release.release.title, release.release)}
				</div>
				{#if release.tracks.length}
					<ol class="tracks nt-signed-list" role="list">
						{#each release.tracks as track (`${track.medium_no}-${track.track_no}-${track.recording_mbid}`)}
							<li class="row">
								<span class="num">{track.medium_no > 1 ? `${track.medium_no}-` : ''}{track.track_no}</span>
								<span class="title">{track.title}</span>
								<span class="dur">{formatTrackDuration(track.duration_ms)}</span>
								{@render action('recording', track.recording_mbid, track.title, track)}
							</li>
						{/each}
					</ol>
				{:else}
					<p class="nt-signed-empty">This release has no listed tracks.</p>
				{/if}
				<p><button type="button" class="nt-button nt-button--ghost" onclick={backToResults}>Back to results</button></p>
			</section>
		{:else if results}
			<section aria-labelledby="results-heading">
				<h2 class="nt-workbench-heading" id="results-heading">Results</h2>
				{#if results.length}
					<ul class="results nt-signed-list" role="list">
						{#each results as hit (hit.mbid)}
							<li>
								<button type="button" id={`result-${hit.mbid}`} class="link" aria-disabled={!!request} onclick={() => openRelease(hit)}>
									{hit.title}
								</button>
								<span>{hit.artist_name ?? 'Unknown artist'}{hit.year ? ` · ${hit.year}` : ''}</span>
							</li>
						{/each}
					</ul>
				{:else}
					<p class="nt-signed-empty">No releases match that search.</p>
				{/if}
			</section>
		{/if}
	{/if}

	{#if summary?.notices.length && !error}
		<section aria-labelledby="updates-heading">
			<h2 class="nt-workbench-heading" id="updates-heading">Updates</h2>
			{#if actionError && !summary.eligible}<p role="alert">{actionError}</p>{/if}
			<ul class="nt-signed-list" role="list">
				{#each summary.notices as item (item.request_id)}
					<li class="row">
						<span class="title">{noticeMessage(item)}</span>
						{#if item.outcome === 'ready'}<a class="nt-button" href={noticePlayHref(item)} aria-label={`Play: ${item.title}`}>Play</a>{/if}
						<button type="button" class="nt-button nt-button--ghost" aria-label={`Dismiss: ${item.title}`}
							aria-disabled={!!request} onclick={() => dismissNotice(item.request_id)}>Dismiss</button>
					</li>
				{/each}
			</ul>
		</section>
	{/if}

	{#if summary && !error}
		<section aria-labelledby="mine-heading">
			<h2 class="nt-workbench-heading" id="mine-heading" tabindex="-1">Your requests</h2>
			{#if summary.requests.length}
				<!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users need to scroll the table.) -->
				<div class="table" tabindex="0" role="region" aria-labelledby="mine-caption">
					<table>
						<caption id="mine-caption" class="nt-visually-hidden">Your track requests</caption>
						<thead>
							<tr><th scope="col">Title</th><th scope="col">Artist</th><th scope="col">Type</th><th scope="col">Status</th><th scope="col">Requested</th></tr>
						</thead>
						<tbody>
							{#each summary.requests as row (row.id)}
								<tr>
									<th scope="row">{row.title}</th>
									<td>{row.artist_name ?? '—'}</td>
									<td>{row.kind === 'release' ? 'Release' : 'Track'}</td>
									<td>
										{row.fulfilment ? fulfilmentLabels[row.fulfilment.state]
											: row.progress ? TRACK_REQUEST_PROGRESS_LABELS[row.progress] : TRACK_REQUEST_STATUS_LABELS[row.status]}
										{#if row.fulfilment?.reason}
											<div>{row.fulfilment.reason.replaceAll('_', ' ')}</div>
										{/if}
										{#if row.status === 'open' && row.fulfilment?.retry_version != null}
											<button type="button" class="nt-button" aria-label={`Retry ${row.title}`}
												aria-disabled={!!request} onclick={() => retryRequest(row)}>Retry</button>
										{/if}
									</td>
									<td>{dateFormat.format(row.created_at * 1000)}</td>
								</tr>
							{/each}
						</tbody>
					</table>
				</div>
			{:else}
				<p class="nt-signed-empty">You haven’t requested anything yet.</p>
			{/if}
		</section>
	{/if}
</main>

<style>
	.release-heading {
		display: flex;
		align-items: center;
		gap: var(--nt-space-2);
	}
	section { border-top: 1px solid var(--nt-border); padding-block: var(--nt-space-3); margin-top: var(--nt-space-3); }
	label { display: block; font-weight: 600; }
	.controls { display: flex; flex-wrap: wrap; gap: var(--nt-space-2); margin-block: var(--nt-space-2); }
	input, button { min-height: 44px; font: inherit; }
	input {
		width: 24rem;
		max-width: 100%;
		padding-inline: var(--nt-space-2);
		background: var(--nt-bg);
		color: var(--nt-fg);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}
	button { font-weight: 600; }
	button[aria-disabled='true'] { opacity: 0.65; }
	ul, ol { list-style: none; padding: 0; margin: 0; }
	.results li { display: flex; flex-wrap: wrap; align-items: baseline; gap: var(--nt-space-2); padding-block: var(--nt-space-1); }
	.results span, .hint, .dur, .num { color: var(--nt-fg-muted); }
	.link { background: none; border: 0; padding: 0; color: inherit; text-decoration: underline; cursor: pointer; text-align: start; }
	.row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--nt-space-2);
		padding-block: var(--nt-space-2);
	}
	.title { flex: 1 1 12rem; }
	.num { min-width: 2.5rem; font-variant-numeric: tabular-nums; }
	.dur { font-variant-numeric: tabular-nums; }
	.request { display: flex; flex-wrap: wrap; align-items: center; gap: var(--nt-space-2); margin-inline-start: auto; }
	.state { margin-inline-start: auto; font-weight: 600; }
	.table { overflow-x: auto; }
	table { border-collapse: collapse; width: 100%; }
	th, td { text-align: start; padding: var(--nt-space-2); border-bottom: 1px solid var(--nt-border); white-space: nowrap; }
	tbody th { font-weight: 400; }
</style>
