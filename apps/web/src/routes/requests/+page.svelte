<script lang="ts">
	import '#lib/design/signed-in.css';
	import Icon from '#lib/design/Icon.svelte';
	import Artwork from '#lib/player/Artwork.svelte';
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
		formatTrackDuration, markRequested, quotaSpent, quotaSummary, spentMessage, trackRequestAction, trackRequestHint, trackRequestStateLabel, createdNotice, REQUEST_COST_NOTE,
		requestArt, requestChip, requestLibraryHref
	} from '#lib/trackRequests.js';

	const account = observeAccountSession(clear);
	const unavailable = 'Track requests aren’t available right now.';
	const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' });
	const [queryMin, queryMax] = TRACK_REQUEST_QUERY_BOUNDS;
	const queryRule = `Enter ${queryMin} to ${queryMax} characters, including at least ${queryMin} letters or digits in a row.`;
	const refreshFailed = 'Requested. Couldn’t refresh the release; try again shortly.';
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
			if (release?.release.mbid === shown.mbid) release = markRequested(release, { id: created.id, kind, mbid, outcome: created.outcome });
			notice = createdNotice(created.outcome, title, summary?.quota?.limit === null);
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

</script>

<svelte:window onpagehide={() => clear()} onpageshow={({ persisted }) => { if (persisted) { clear(''); void load(undefined); } }} onstorage={({ key }) => { if (key === LIBRARY_AUTH_TRANSITION_KEY) clear(); }} />
<svelte:head><title>Requests — NNTune</title></svelte:head>

{#snippet action(kind: TrackRequestKind, mbid: string, title: string, state: TrackRequestState)}
	{@const next = trackRequestAction(state)}
	{@const hint = trackRequestHint(state)}
	{#if next === 'available'}
		<a class="nt-button" href="/library" aria-label={`Play ${title} from your library`}>Play</a>
	{:else if next === 'requested'}
		<span class="request">
			{#if hint}<span class="hint">{hint}</span>{/if}
			<span class="state"><Icon name="check" size={16} />{trackRequestStateLabel(next)}</span>
		</span>
	{:else}
		<span class="request">
			{#if hint}<span class="hint">{hint}</span>{/if}
			<button type="button" class="nt-button" aria-label={`Request: ${title}`}
				aria-disabled={!!request || spent} aria-describedby={spent ? 'quota-spent' : summary?.quota?.limit == null ? undefined : 'request-cost'}
				onclick={() => ask(kind, mbid, title, state)}>Request</button>
		</span>
	{/if}
{/snippet}

<main class="nt-workbench-page nt-signed-page nt-signed-page--compact requests" id="main-content" aria-busy={!summary && !error}>
	<h1 class="nt-workbench-title" tabindex="-1" bind:this={heading}>Requests</h1>
	{#if error}
		<div class="banner" role="alert">
			<Icon name="alert-triangle" size={20} />
			<div><p>{error}</p>{#if signedOut}<p><a href="/login">Log in</a></p>{/if}</div>
		</div>
	{:else if !summary}
		<p class="quiet" role="status">Loading…</p>
	{:else if !summary.eligible}
		<div class="banner" role="status">
			<Icon name="alert-triangle" size={20} />
			<p>Requesting missing tracks needs a paid plan. <a href="/pricing">See plans</a></p>
		</div>
	{:else if summary.quota}
		<p class="lede">Request a missing track or release to add it to your library.</p>
		<div class="banner" class:spent>
			<Icon name={spent ? 'alert-triangle' : 'clock'} size={20} />
			<div>
				<p>{quotaSummary(summary.quota)}</p>
				{#if summary.quota.limit !== null}<p id="request-cost" class="fine">{REQUEST_COST_NOTE}</p>{/if}
				{#if spent}<p id="quota-spent" role="status">{spentText}</p>{/if}
			</div>
		</div>

		<search>
			<form aria-labelledby="search-label" onsubmit={search}>
				<label id="search-label" class="nt-visually-hidden" for="release-query">Search releases by title or artist</label>
				<div class="controls">
					<div class="field">
						<Icon name="search" size={20} />
						<input id="release-query" name="query" type="search" required minlength={queryMin} placeholder="Release or artist"
							autocomplete="off" bind:value={query} bind:this={queryInput} aria-invalid={!!queryError}
							aria-describedby={queryError ? 'release-query-error' : undefined} oninput={() => { queryError = ''; }} />
					</div>
					<button class="nt-button go" aria-disabled={!!request}>Search</button>
				</div>
				{#if queryError}<div id="release-query-error" class="fine bad-text" role="alert">{queryError}</div>{/if}
			</form>
		</search>

		<div class="notice" role="status">{request ? 'Working…' : notice}</div>
		{#if actionError}
			<div class="banner bad" role="alert"><Icon name="alert-triangle" size={20} /><p>{actionError}</p></div>
		{/if}

		{#if release}
			<section aria-labelledby="release-heading">
				<div class="release-head">
					<Artwork src={requestArt('release', release.release.mbid)} alt={`${release.release.title} cover`} class="cover" />
					<div class="release-text">
						<p class="kind">Release</p>
						<h2 id="release-heading" tabindex="-1" bind:this={releaseHeading}>{release.release.title}</h2>
						<p class="sub">{release.release.artist_name ?? 'Unknown artist'}{release.release.year ? ` · ${release.release.year}` : ''}</p>
						<div class="whole">
							<span>Whole release</span>
							{@render action('release', release.release.mbid, release.release.title, release.release)}
						</div>
					</div>
				</div>
				{#if release.tracks.length}
					<ol class="tracks" role="list" aria-label={`${release.release.title} tracks`}>
						{#each release.tracks as track (`${track.medium_no}-${track.track_no}-${track.recording_mbid}`)}
							<li class="track">
								<span class="num">{track.medium_no > 1 ? `${track.medium_no}-` : ''}{track.track_no}</span>
								<span class="name">{track.title}</span>
								<span class="dur">{formatTrackDuration(track.duration_ms)}</span>
								{@render action('recording', track.recording_mbid, track.title, track)}
							</li>
						{/each}
					</ol>
				{:else}
					<p class="nt-signed-empty">This release has no listed tracks.</p>
				{/if}
				<button type="button" class="nt-button nt-button--ghost back" onclick={backToResults}>Back to results</button>
			</section>
		{:else if results}
			<section aria-labelledby="results-heading">
				<h2 id="results-heading">Results</h2>
				{#if results.length}
					<ul class="rows" role="list">
						{#each results as hit (hit.mbid)}
							<li class="item">
								<Artwork src={requestArt('release', hit.mbid)} alt={`${hit.title} cover`} class="art" />
								<span class="text">
									<button type="button" id={`result-${hit.mbid}`} class="link title" aria-disabled={!!request} onclick={() => openRelease(hit)}>
										{hit.title}
									</button>
									<span class="sub">{hit.artist_name ?? 'Unknown artist'}{hit.year ? ` · ${hit.year}` : ''}</span>
								</span>
							</li>
						{/each}
					</ul>
				{:else}
					<p class="nt-signed-empty">No releases match that search.</p>
				{/if}
			</section>
		{/if}
	{/if}

	{#if summary && !error}
		<section aria-labelledby="mine-heading">
			<h2 id="mine-heading" tabindex="-1">Your requests</h2>
			{#if summary.requests.length}
				<ul class="rows" role="list" aria-label="Your track requests">
					{#each summary.requests as row (row.id)}
						{@const chip = requestChip(row)}
						{@const href = requestLibraryHref(row)}
						<li class="item">
							<Artwork src={requestArt(row.kind, row.mbid)} alt={`${row.title} artwork`} class="art" />
							<span class="text">
								{#if href}<a class="title" {href}>{row.title}</a>{:else}<span class="title">{row.title}</span>{/if}
								<span class="sub">{row.artist_name ?? 'Unknown artist'} · {row.kind === 'release' ? 'Release' : 'Track'} · {dateFormat.format(row.created_at * 1000)}</span>
								{#if row.fulfilment?.reason}<span class="sub">{row.fulfilment.reason.replaceAll('_', ' ')}</span>{/if}
							</span>
							<span class="chip {chip.tone}">{chip.label}</span>
							{#if row.status === 'open' && row.fulfilment?.retry_version != null}
								<button type="button" class="nt-button nt-button--ghost retry" aria-label={`Retry ${row.title}`}
									aria-disabled={!!request} onclick={() => retryRequest(row)}>Retry</button>
							{/if}
						</li>
					{/each}
				</ul>
			{:else}
				<p class="nt-signed-empty">You haven’t requested anything yet.</p>
			{/if}
		</section>
	{/if}
</main>

<style>
	main.requests { display: grid; align-content: start; gap: var(--nt-space-px-16); }
	main.requests > :global(*) { margin-block: 0; }
	h1 { margin-block-end: 0; }
	h2 { margin: 0; font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-strong); line-height: var(--nt-leading-base); }
	p { margin: 0; }
	.lede, .sub, .hint, .quiet, .fine, .kind, .num, .dur { color: var(--nt-fg-muted); }
	.fine, .sub, .hint, .kind { font-size: var(--nt-text-sm); line-height: var(--nt-leading-sm); }
	main.requests .banner { display: flex; align-items: flex-start; gap: var(--nt-space-px-12); padding: var(--nt-space-px-12) var(--nt-space-px-16); border: 0; border-radius: var(--nt-radius-md); background: var(--nt-surface-tint); color: var(--nt-fg); }
	.banner > :global(svg) { flex: none; margin-block-start: 2px; color: var(--nt-fg-muted); }
	.banner > div { display: grid; gap: var(--nt-space-px-4); }
	main.requests .banner.spent { background: color-mix(in srgb, var(--nt-accent) 14%, var(--nt-surface-pane)); }
	.banner.spent > :global(svg) { color: var(--nt-accent); }
	main.requests .banner.bad { background: color-mix(in srgb, var(--nt-bad) 14%, var(--nt-surface-pane)); }
	.banner.bad > :global(svg) { color: var(--nt-bad); }
	.bad-text { color: var(--nt-bad-text); }
	.notice:not(:empty) { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	main.requests section { margin: var(--nt-space-px-16) 0 0; padding: 0; border: 0; background: none; display: grid; gap: var(--nt-space-px-12); }
	.controls { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); }
	.field { position: relative; flex: 1 1 16rem; display: flex; align-items: center; }
	.field > :global(svg) { position: absolute; inset-inline-start: var(--nt-space-px-16); color: var(--nt-fg-muted); pointer-events: none; }
	main.requests .field input { inline-size: 100%; min-block-size: var(--nt-control); padding-inline: 2.75rem var(--nt-space-px-16); border: 1px solid transparent; border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint-hover); }
	main.requests .field input:hover { border-color: var(--nt-fg-muted); }
	.field input::placeholder { color: var(--nt-fg-muted); }
	main.requests .nt-button { min-block-size: 2.5rem; padding-inline: var(--nt-space-px-16); border-radius: var(--nt-radius-pill); }
	main.requests .nt-button.go { min-block-size: var(--nt-control); padding-inline: var(--nt-space-px-24); }
	main.requests .nt-button:not(.go, .nt-button--ghost) { border-color: var(--nt-fg-muted); background: transparent; color: var(--nt-fg); }
	main.requests .nt-button:not(.go, .nt-button--ghost):hover { border-color: var(--nt-fg); background: var(--nt-surface-tint); }
	main.requests .whole .nt-button:not(.go, .nt-button--ghost) { border-color: transparent; background: var(--nt-accent); color: var(--nt-accent-fg); }
	main.requests .nt-button--ghost { border-color: var(--nt-fg-muted); background: transparent; }
	[aria-disabled='true'] { opacity: 0.65; }
	ul, ol { list-style: none; padding: 0; margin: 0; }
	.item, .track { position: relative; display: flex; align-items: center; gap: var(--nt-space-px-16); padding: var(--nt-space-px-8) var(--nt-space-px-16); border-radius: var(--nt-radius-md); transition: background var(--nt-dur-fade) ease-out; }
	.item:hover, .item:focus-within, .track:hover { background: var(--nt-surface-tint); }
	.item :global(.art) { flex: none; inline-size: 3.5rem; block-size: 3.5rem; border-radius: var(--nt-radius-sm); object-fit: cover; }
	.text { display: grid; flex: 1; min-inline-size: 0; }
	.title { overflow: hidden; color: var(--nt-fg); font-size: var(--nt-text-base); line-height: var(--nt-leading-base); text-decoration: none; text-overflow: ellipsis; white-space: nowrap; }
	a.title::after, button.title::after { content: ''; position: absolute; inset: 0; }
	a.title:hover, button.title:hover { text-decoration: underline; }
	.item button.link { padding: 0; border: 0; background: none; font: inherit; text-align: start; cursor: pointer; }
	.sub { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.chip { flex: none; display: inline-flex; align-items: center; gap: var(--nt-space-px-8); padding: var(--nt-space-px-4) var(--nt-space-px-12); border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint); font-size: var(--nt-text-xs); font-weight: var(--nt-weight-strong); }
	.chip::before { content: ''; inline-size: 0.5rem; block-size: 0.5rem; border-radius: 50%; background: var(--nt-fg-muted); }
	.chip.progress::before { background: var(--nt-accent); }
	.chip.available::before { background: var(--nt-good); }
	.chip.failed::before { background: var(--nt-bad); }
	.chip.declined { color: var(--nt-fg-muted); }
	.chip.declined::before { background: none; box-shadow: inset 0 0 0 1.5px var(--nt-fg-muted); }
	.retry { position: relative; z-index: 1; }
	.release-head { display: flex; align-items: flex-end; gap: var(--nt-space-px-24); padding-block-end: var(--nt-space-px-8); }
	.release-head :global(.cover) { flex: none; inline-size: 9rem; aspect-ratio: 1; border-radius: var(--nt-radius-sm); object-fit: cover; box-shadow: 0 16px 24px rgb(0 0 0 / 0.3), 0 6px 8px rgb(0 0 0 / 0.2); }
	.release-text { display: grid; gap: var(--nt-space-px-4); min-inline-size: 0; }
	.kind { font-weight: var(--nt-weight-strong); }
	.release-text h2 { font-size: var(--nt-text-3xl); font-weight: var(--nt-weight-display); letter-spacing: -0.03em; line-height: var(--nt-leading-3xl); overflow-wrap: anywhere; }
	.whole { display: flex; flex-wrap: wrap; align-items: center; gap: var(--nt-space-px-12); margin-block-start: var(--nt-space-px-8); }
	.track { display: grid; grid-template-columns: 2.5rem minmax(0, 1fr) auto auto; min-block-size: 3.5rem; }
	.name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.num { text-align: center; font-size: var(--nt-text-sm); font-variant-numeric: tabular-nums; }
	.dur { font-size: var(--nt-text-sm); font-variant-numeric: tabular-nums; }
	.request { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: var(--nt-space-px-12); }
	.state { display: inline-flex; align-items: center; gap: var(--nt-space-px-4); color: var(--nt-accent); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); }
	.back { justify-self: start; }
	@media (max-width: 40rem) {
		.release-head { flex-direction: column; align-items: flex-start; gap: var(--nt-space-px-16); }
		.release-head :global(.cover) { inline-size: min(11rem, 55vw); }
		.item, .track { padding-inline: var(--nt-space-px-8); gap: var(--nt-space-px-12); }
		.item { flex-wrap: wrap; }
		.item .text { flex-basis: calc(100% - 4.25rem); }
		.item .sub { white-space: normal; }
		.item .chip { margin-inline-start: 4.25rem; }
		.track { grid-template-columns: 2rem minmax(0, 1fr) auto; }
		.track > .request, .track > a { grid-column: 2 / -1; justify-content: flex-start; justify-self: start; }
	}
</style>
