import { describe, expect, it, vi } from 'vitest';
import ts from 'typescript';
import { parse } from 'svelte/compiler';
import {
	ApiError, isTrackRequestQuery, TRACK_REQUEST_QUERY_BOUNDS, type TrackRequestRelease, type TrackRequestSummary
} from '#lib/api/client.js';
import { nextUtcMonthStart } from '#lib/billing/planLimit.js';
import { LIBRARY_AUTH_TRANSITION_KEY } from '#lib/library/cache.js';
import * as presentation from '#lib/trackRequests.js';

// Run the real page script with a stubbed API and auth fence; rendering follows
// `error`/`summary`, so a cleared summary means the controls are gone.
const sources = import.meta.glob('./+page.svelte', {
	query: '?raw', import: 'default', eager: true
}) as Record<string, string>;

type Call = (...args: unknown[]) => Promise<unknown>;
type State = {
	summary: TrackRequestSummary | null; error: string; release: TrackRequestRelease | null;
	results: unknown[] | null; actionError: string; notice: string; queryError: string; limitHit: boolean; query: string;
};
type Page = {
	search(event: { preventDefault(): void }): Promise<void>;
	openRelease(hit: { mbid: string }): Promise<void>;
	ask(kind: 'release' | 'recording', mbid: string, title: string, state: object): Promise<void>;
	backToResults(): Promise<void>;
	/** Type into the search field through its markup: the bound value, then its input handler. */
	type(text: string): void;
	/** Dispatch a `<svelte:window>` event through its markup handler. */
	window(name: string, event?: object): void;
	read(): State;
};

const RELEASE_MBID = '11111111-1111-4111-8111-111111111111';
const TRACK_MBID = '22222222-2222-4222-8222-222222222222';
const state = { available: false, request_id: null, request_status: null, supporting: false, open_request: false };
const BINDING = `${'b'.repeat(42)}A`;
const SUMMARY = { eligible: true, quota: { limit: 5, remaining: 3, resets_at: 1_796_083_200 }, requests: [], binding: BINDING };
const SPENT = { ...SUMMARY, quota: { limit: 5, used: 5, remaining: 0, resets_at: 1_796_083_200 } };
const RELEASE = {
	release: { mbid: RELEASE_MBID, title: 'Low Tide', artist_name: 'North Harbor', year: 2001, ...state },
	tracks: [{ recording_mbid: TRACK_MBID, title: 'Coral', duration_ms: 1000, medium_no: 1, track_no: 1, ...state }]
};
const off = () => Promise.reject(new ApiError(404, 'not_found', 'Not found'));
const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

/** The search field's opening tag in the page markup. */
const queryField = (source: string) => source.slice(source.indexOf('<input id="release-query"'), source.indexOf('/>', source.indexOf('<input id="release-query"')));

/** The `<svelte:window>` handler source for `on<name>`. */
function windowHandler(source: string, name: string) {
	const node = parse(source, { modern: true }).fragment.nodes.find((child) => child.type === 'SvelteWindow');
	const attribute = node?.attributes.find((item) => item.type === 'Attribute' && item.name === `on${name}`);
	const value = attribute?.type === 'Attribute' && !Array.isArray(attribute.value) && attribute.value !== true ? attribute.value.expression : null;
	return value ? source.slice((value as unknown as { start: number }).start, (value as unknown as { end: number }).end) : '() => {}';
}

/** `extra` replaces page globals such as `setTimeout`, `Date` or `document`. */
async function mount(api: Record<string, Call>, extra: Record<string, unknown> = {}) {
	api = { readSessionBinding: () => Promise.resolve(BINDING), ...api };
	const source = sources['./+page.svelte'];
	const start = source.indexOf('>', source.indexOf('<script')) + 1;
	const parsed = ts.createSourceFile('requests.ts', source.slice(start, source.indexOf('</script', start)), ts.ScriptTarget.Latest, true);
	const body = parsed.statements.filter((node) => !ts.isImportDeclaration(node)).map((node) => node.getText(parsed)).join('\n');
	const compiled = ts.transpileModule(body, {
		compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext }
	}).outputText;
	const calls: string[] = [];
	const sent: unknown[][] = [];
	const fence = { isCurrent: () => true, run: async <T>(work: () => T) => work() };
	let mounted: (() => void) | undefined;
	const effects: (() => (() => void) | void)[] = [];
	const withdrawPaywall = vi.fn();
	class ApiClient {
		constructor({ session }: { session: { binding?: string } }) {
			for (const [name, send] of Object.entries(api))
				(this as unknown as Record<string, Call>)[name] = (...args) => {
					calls.push(name);
					sent.push([name, session.binding, ...args.slice(0, -1)]);
					return send(...args);
				};
		}
	}
	const bindings = {
		...presentation, ApiClient, ApiError, isTrackRequestQuery, TRACK_REQUEST_QUERY_BOUNDS, nextUtcMonthStart,
		LIBRARY_AUTH_TRANSITION_KEY, PUBLIC_API_BASE_URL: 'https://api.example.test', withdrawPaywall,
		TRACK_REQUESTS_DIMENSION: 'track_requests_month',
		observeAccountSession: () => ({ prepare() {}, capture: async () => fence, dispose() {} }),
		subscribeLocalAuthTransition: () => () => {},
		onMount: (work: () => void) => { mounted = work; },
		tick: () => Promise.resolve(), untrack: <T>(work: () => T) => work(),
		document: { activeElement: null, getElementById: () => null, visibilityState: 'visible', addEventListener() {}, removeEventListener() {} },
		handlers: Object.fromEntries(['pagehide', 'pageshow'].map((name) => [name, windowHandler(source, name)])),
		field: { bound: queryField(source).match(/bind:value=\{(\w+)\}/)?.[1], onInput: queryField(source).match(/oninput=\{(.+)\} $/s)?.[1] },
		$state: Object.assign(<T>(value: T) => value, { raw: <T>(value: T) => value }),
		$derived: <T>(value: T) => value,
		$effect: (work: () => (() => void) | void) => { effects.push(work); },
		...extra
	};
	const page = new Function(...Object.keys(bindings), `
		${compiled}
		return {
			search, openRelease, ask, backToResults,
			type: (text) => { eval(field.bound + ' = text'); eval(field.onInput)(); },
			window: (name, event = {}) => eval(handlers[name])(event),
			read: () => ({ summary, error, release, results, actionError, notice, queryError, limitHit, query })
		};
	`)(...Object.values(bindings)) as Page;
	mounted?.();
	await flush();
	return { page, calls, sent, source, effects, withdrawPaywall };
}

describe('member track-request page', () => {
	it('clears to “not available” when the flag is switched off after a write, sending it once', async () => {
		let enabled = true;
		const { page, calls } = await mount({
			readTrackRequests: () => enabled ? Promise.resolve(SUMMARY) : off(),
			readTrackRequestRelease: () => Promise.resolve(RELEASE),
			createTrackRequest: () => {
				enabled = false;
				return Promise.resolve({ id: 'r1', outcome: 'created', kind: 'recording', mbid: TRACK_MBID, title: 'Coral', artist_name: null });
			}
		});
		await page.openRelease({ mbid: RELEASE_MBID });
		expect(page.read().release).not.toBeNull();

		await page.ask('recording', TRACK_MBID, 'Coral', RELEASE.tracks[0]);
		await page.ask('recording', TRACK_MBID, 'Coral', RELEASE.tracks[0]);

		expect(page.read()).toMatchObject({ summary: null, release: null, error: 'Track requests aren’t available right now.' });
		expect(calls.filter((name) => name === 'createTrackRequest')).toHaveLength(1);
		expect(calls.filter((name) => name === 'readTrackRequestRelease')).toHaveLength(1);
	});

	it('re-reads the summary after a search 404 and clears when it is switched off', async () => {
		let enabled = true;
		const { page, calls } = await mount({
			readTrackRequests: () => enabled ? Promise.resolve(SUMMARY) : off(),
			searchTrackRequestReleases: () => { enabled = false; return off(); }
		});
		page.type('low tide');
		await page.search({ preventDefault() {} });
		expect(calls).toEqual(['readSessionBinding', 'readTrackRequests', 'searchTrackRequestReleases', 'readTrackRequests']);
		expect(page.read()).toMatchObject({ summary: null, error: 'Track requests aren’t available right now.' });
	});

	it('keeps the item message after a release 404 when the feature is still on', async () => {
		const { page, calls } = await mount({
			readTrackRequests: () => Promise.resolve(SUMMARY),
			readTrackRequestRelease: off
		});
		await page.openRelease({ mbid: RELEASE_MBID });
		expect(calls).toEqual(['readSessionBinding', 'readTrackRequests', 'readTrackRequestRelease', 'readTrackRequests']);
		expect(page.read()).toMatchObject({ summary: SUMMARY, error: '', actionError: 'That release is no longer in the catalogue.' });
	});

	it('shows a confirmed request at once and keeps it when the refresh fails', async () => {
		const { page, calls } = await mount({
			readTrackRequests: () => Promise.resolve(SUMMARY),
			readTrackRequestRelease: () => calls.includes('createTrackRequest')
				? Promise.reject(new ApiError(503, 'unavailable', 'Down')) : Promise.resolve(RELEASE),
			createTrackRequest: () => Promise.resolve({ id: 'r1', outcome: 'joined', kind: 'release', mbid: RELEASE_MBID, title: 'Low Tide', artist_name: null })
		});
		await page.openRelease({ mbid: RELEASE_MBID });
		await page.ask('release', RELEASE_MBID, 'Low Tide', RELEASE.release);

		const { release, actionError, notice } = page.read();
		expect(release?.release).toMatchObject({ supporting: true, request_status: 'open', open_request: true, request_id: 'r1' });
		expect(presentation.trackRequestAction(release!.release)).toBe('requested');
		expect(actionError).toBe('Requested. Couldn’t refresh the release; try again shortly.');
		expect(notice).toBe('Requested “Low Tide”. This used 1 of your requests this month.');
		expect(calls.filter((name) => name === 'createTrackRequest')).toHaveLength(1);
	});

	it('offers Play, not Request, on a library track and has no vote or duplicate-skip copy', async () => {
		const { source } = await mount({ readTrackRequests: () => Promise.resolve(SUMMARY) });
		expect(source).toContain('{#if next === \'available\'}\n\t\t<a class="nt-button" href="/library"');
		expect(source).not.toMatch(/vote|already in the queue/i);
	});

	it('spends a request on a song others already asked for and never promises a free vote', async () => {
		const crowd = { ...RELEASE.tracks[0], open_request: true, requesters: 2 };
		const { page, calls } = await mount({
			readTrackRequests: () => Promise.resolve(SUMMARY),
			readTrackRequestRelease: () => calls.includes('createTrackRequest')
				? Promise.reject(new ApiError(503, 'unavailable', 'Down')) : Promise.resolve({ ...RELEASE, tracks: [crowd] }),
			createTrackRequest: () => Promise.resolve({ id: 'mine', outcome: 'joined', kind: 'recording', mbid: TRACK_MBID, title: 'Coral', artist_name: null })
		});
		await page.openRelease({ mbid: RELEASE_MBID });
		expect(presentation.trackRequestAction(crowd)).toBe('request');
		await page.ask('recording', TRACK_MBID, 'Coral', crowd);
		const { notice, release } = page.read();
		expect(release?.tracks[0]).toMatchObject({ supporting: true, requesters: 3 });
		expect(notice).toBe('Requested “Coral”. This used 1 of your requests this month.');
		expect(notice).not.toMatch(/vote|free/i);
	});

	it('counts the search limit in code points, sends 100 of them and shows the rule without sending', async () => {
		const { page, calls, sent, source } = await mount({
			readTrackRequests: () => Promise.resolve(SUMMARY),
			searchTrackRequestReleases: () => Promise.resolve([])
		});
		// No maxlength: browsers count it in UTF-16 units, which would cut supplementary-plane text short.
		const input = queryField(source);
		expect(input).toContain('bind:value={query}');
		expect(input).not.toMatch(/maxlength/i);
		page.type(`abc${'𝄞'.repeat(98)}`);
		await page.search({ preventDefault() {} });
		expect(page.read().queryError).toMatch(/^Enter 3 to 100 characters/);
		expect(calls).toEqual(['readSessionBinding', 'readTrackRequests']);

		const hundred = `abc${'𝄞'.repeat(97)}`;
		page.type(hundred);
		expect(page.read().queryError).toBe('');
		await page.search({ preventDefault() {} });
		expect(page.read().queryError).toBe('');
		expect(sent.at(-1)).toEqual(['searchTrackRequestReleases', BINDING, hundred]);
	});

	it('re-reads the summary after a search transport failure and clears when it is switched off', async () => {
		let enabled = true;
		const { page, calls } = await mount({
			readTrackRequests: () => enabled ? Promise.resolve(SUMMARY) : off(),
			searchTrackRequestReleases: () => { enabled = false; return Promise.reject(new TypeError('Failed to fetch')); }
		});
		page.type('low tide');
		await page.search({ preventDefault() {} });
		expect(calls).toEqual(['readSessionBinding', 'readTrackRequests', 'searchTrackRequestReleases', 'readTrackRequests']);
		expect(page.read()).toMatchObject({ summary: null, error: 'Track requests aren’t available right now.' });
	});

	it('keeps a refused request’s own message when the follow-up reads fail', async () => {
		let created = false;
		const { page } = await mount({
			readTrackRequests: () => created ? Promise.reject(new ApiError(503, 'unavailable', 'Down')) : Promise.resolve(SUMMARY),
			readTrackRequestRelease: () => created ? Promise.reject(new ApiError(503, 'unavailable', 'Down')) : Promise.resolve(RELEASE),
			createTrackRequest: () => { created = true; return Promise.reject(new ApiError(409, 'conflict', 'already available')); }
		});
		await page.openRelease({ mbid: RELEASE_MBID });
		await page.ask('recording', TRACK_MBID, 'Coral', RELEASE.tracks[0]);
		expect(page.read()).toMatchObject({ actionError: '“Coral” is already available to play.', notice: '' });
		expect(page.read().release?.tracks[0]).toMatchObject({ supporting: false });
	});

	it('says plainly when a song could not be found and nothing was used', async () => {
		const { page } = await mount({
			readTrackRequests: () => Promise.resolve(SUMMARY),
			readTrackRequestRelease: () => Promise.resolve(RELEASE),
			createTrackRequest: () => Promise.reject(new ApiError(409, 'conflict', 'could not find this one'))
		});
		await page.openRelease({ mbid: RELEASE_MBID });
		await page.ask('recording', TRACK_MBID, 'Coral', RELEASE.tracks[0]);
		expect(page.read()).toMatchObject({ actionError: 'Couldn’t find “Coral”. No request was used.', notice: '' });
	});

	it('sends the request under the summary binding and leaves Back to results in place', async () => {
		let refresh: (value: unknown) => void = () => {};
		const { page, sent } = await mount({
			readTrackRequests: () => Promise.resolve(SUMMARY),
			readTrackRequestRelease: () => sent.some(([name]) => name === 'createTrackRequest')
				? new Promise((resolve) => { refresh = resolve; }) : Promise.resolve(RELEASE),
			createTrackRequest: () => Promise.resolve({ id: 'r1', outcome: 'created', kind: 'recording', mbid: TRACK_MBID, title: 'Coral', artist_name: null })
		});
		await page.openRelease({ mbid: RELEASE_MBID });
		const asked = page.ask('recording', TRACK_MBID, 'Coral', RELEASE.tracks[0]);
		await flush();
		await page.backToResults();
		refresh(RELEASE);
		await asked;
		expect(sent).toContainEqual(['createTrackRequest', BINDING, 'recording', TRACK_MBID]);
		expect(page.read()).toMatchObject({ release: null, notice: 'Requested “Coral”. This used 1 of your requests this month.', actionError: '' });
	});

	it('restarts from a fresh binding read when the request answers a replaced session, sending it once', async () => {
		const { page, calls, withdrawPaywall } = await mount({
			readTrackRequests: () => Promise.resolve(SUMMARY),
			readTrackRequestRelease: () => Promise.resolve(RELEASE),
			createTrackRequest: () => Promise.reject(new ApiError(412, 'request_failed', 'session binding mismatch'))
		});
		await page.openRelease({ mbid: RELEASE_MBID });
		await page.ask('recording', TRACK_MBID, 'Coral', RELEASE.tracks[0]);
		await flush();
		expect(calls).toEqual(['readSessionBinding', 'readTrackRequests', 'readTrackRequestRelease', 'createTrackRequest',
			'readSessionBinding', 'readTrackRequests']);
		expect(page.read()).toMatchObject({ summary: SUMMARY, release: null, error: '', notice: '', actionError: '' });
		expect(withdrawPaywall).toHaveBeenCalledWith();
	});

	it('re-reads the summary after a request deadline and clears when it is switched off', async () => {
		let enabled = true;
		const { page, calls } = await mount({
			readTrackRequests: () => enabled ? Promise.resolve(SUMMARY) : off(),
			searchTrackRequestReleases: () => {
				enabled = false;
				return Promise.reject(new ApiError(504, 'request_timeout', 'request timed out after 15000ms deadline', null, true));
			}
		});
		page.type('low tide');
		await page.search({ preventDefault() {} });
		expect(calls).toEqual(['readSessionBinding', 'readTrackRequests', 'searchTrackRequestReleases', 'readTrackRequests']);
		expect(page.read()).toMatchObject({ summary: null, error: 'Track requests aren’t available right now.' });
	});

	it('keeps the page without a re-check after a server error that is not a deadline', async () => {
		const { page, calls } = await mount({
			readTrackRequests: () => Promise.resolve(SUMMARY),
			searchTrackRequestReleases: () => Promise.reject(new ApiError(504, 'unavailable', 'Gateway timeout', null, true))
		});
		page.type('low tide');
		await page.search({ preventDefault() {} });
		expect(calls).toEqual(['readSessionBinding', 'readTrackRequests', 'searchTrackRequestReleases']);
		expect(page.read()).toMatchObject({ summary: SUMMARY, actionError: 'Search didn’t finish. Try again.' });
	});

	it('clears the release view and results when a re-check reads another session', async () => {
		let reads = 0;
		const hit = { mbid: RELEASE_MBID, title: 'Low Tide', artist_name: null, year: null };
		const { page, calls } = await mount({
			readTrackRequests: () => Promise.resolve(++reads === 1 ? SUMMARY : { ...SUMMARY, binding: `${'c'.repeat(42)}A` }),
			searchTrackRequestReleases: () => calls.filter((name) => name === 'searchTrackRequestReleases').length === 1
				? Promise.resolve([hit]) : Promise.reject(new TypeError('Failed to fetch')),
			readTrackRequestRelease: () => Promise.resolve(RELEASE)
		});
		page.type('low tide');
		await page.search({ preventDefault() {} });
		await page.openRelease(hit);
		expect(page.read()).toMatchObject({ results: [hit], release: RELEASE });

		await page.search({ preventDefault() {} });
		await flush();
		// The fresh binding read still disagrees with the summary, so the restart ends the page.
		expect(page.read()).toMatchObject({
			summary: null, results: null, release: null, notice: '', actionError: '',
			error: 'Your session changed. Reload this page to continue.'
		});
		expect(calls.slice(-2)).toEqual(['readSessionBinding', 'readTrackRequests']);
	});

	it('clears the release view instead of refreshing it when the post-request summary reads another session', async () => {
		let reads = 0;
		const { page, calls } = await mount({
			readTrackRequests: () => Promise.resolve(++reads === 1 ? SUMMARY : { ...SUMMARY, binding: `${'c'.repeat(42)}A` }),
			readTrackRequestRelease: () => Promise.resolve(RELEASE),
			createTrackRequest: () => Promise.resolve({ id: 'r1', outcome: 'created', kind: 'recording', mbid: TRACK_MBID, title: 'Coral', artist_name: null })
		});
		await page.openRelease({ mbid: RELEASE_MBID });
		await page.ask('recording', TRACK_MBID, 'Coral', RELEASE.tracks[0]);
		await flush();
		expect(page.read()).toMatchObject({ summary: null, release: null, error: 'Your session changed. Reload this page to continue.' });
		expect(calls.filter((name) => name === 'readTrackRequestRelease')).toHaveLength(1);
	});

	it('reads the binding first and sends it on the summary, search and release reads', async () => {
		const hit = { mbid: RELEASE_MBID, title: 'Low Tide', artist_name: null, year: null };
		const { page, sent } = await mount({
			readTrackRequests: () => Promise.resolve(SUMMARY),
			searchTrackRequestReleases: () => Promise.resolve([hit]),
			readTrackRequestRelease: () => Promise.resolve(RELEASE)
		});
		page.type('low tide');
		await page.search({ preventDefault() {} });
		await page.openRelease(hit);
		expect(sent).toEqual([['readSessionBinding', undefined], ['readTrackRequests', BINDING],
			['searchTrackRequestReleases', BINDING, 'low tide'], ['readTrackRequestRelease', BINDING, RELEASE_MBID]]);
	});

	it('clears every account view and the quota prompt on a 412 read, then reads under the new binding', async () => {
		const next = `${'c'.repeat(42)}A`;
		const spentSummary = { ...SUMMARY, quota: { limit: 5, used: 5, remaining: 0, resets_at: 1_796_083_200 } };
		let server = BINDING;
		const hit = { mbid: RELEASE_MBID, title: 'Low Tide', artist_name: null, year: null };
		const { page, sent, withdrawPaywall } = await mount({
			readSessionBinding: () => Promise.resolve(server),
			readTrackRequests: () => Promise.resolve({ ...spentSummary, binding: server }),
			searchTrackRequestReleases: () => server === BINDING ? Promise.resolve([hit])
				: Promise.reject(new ApiError(412, 'request_failed', 'session binding mismatch')),
			readTrackRequestRelease: () => Promise.resolve(RELEASE),
			createTrackRequest: () => Promise.reject(new ApiError(402, 'plan_limit_exceeded', 'limit'))
		});
		page.type('low tide');
		await page.search({ preventDefault() {} });
		await page.openRelease(hit);
		await page.ask('recording', TRACK_MBID, 'Coral', RELEASE.tracks[0]);
		expect(page.read()).toMatchObject({ limitHit: true, release: RELEASE, results: [hit], actionError: expect.any(String) });

		server = next;
		await page.search({ preventDefault() {} });
		await flush();
		expect(withdrawPaywall).toHaveBeenCalledWith();
		expect(sent.slice(-3)).toEqual([['searchTrackRequestReleases', BINDING, 'low tide'], ['readSessionBinding', undefined],
			['readTrackRequests', next]]);
		expect(page.read()).toMatchObject({
			summary: { ...spentSummary, binding: next }, error: '', results: null, release: null,
			limitHit: false, actionError: '', notice: '', queryError: '', query: ''
		});
	});

	it('refreshes a spent quota when its reset passes, by timer while visible and on return to the tab', async () => {
		const spentSummary = { ...SUMMARY, quota: { limit: 5, used: 5, remaining: 0, resets_at: 1_796_083_200 } };
		const reset = spentSummary.quota.resets_at * 1000;
		let clock = reset - 5_000;
		const timers: { work: () => void; delay: number }[] = [];
		const listeners = new Map<string, () => void>();
		const document = {
			activeElement: null, getElementById: () => null, visibilityState: 'visible',
			addEventListener: (name: string, work: () => void) => listeners.set(name, work),
			removeEventListener: (name: string) => listeners.delete(name)
		};
		let reads = 0;
		const { page, calls, effects } = await mount({
			readTrackRequests: () => Promise.resolve(++reads === 1 ? spentSummary : SUMMARY)
		}, {
			document, Date: { now: () => clock },
			setTimeout: (work: () => void, delay: number) => timers.push({ work, delay }), clearTimeout: () => {}
		});
		const stop = effects[0]() as () => void;
		expect(timers.at(-1)?.delay).toBe(5_000);
		clock = reset + 1;
		timers.at(-1)!.work();
		await flush();
		expect(calls.filter((name) => name === 'readTrackRequests')).toHaveLength(2);
		expect(page.read().summary).toEqual(SUMMARY);
		stop();
		expect(listeners.size).toBe(0);

		// Hidden at the reset: no timer runs, and becoming visible again refreshes.
		const away = { ...document, visibilityState: 'hidden' };
		const hidden = await mount({ readTrackRequests: () => Promise.resolve(spentSummary) }, {
			document: away, Date: { now: () => clock },
			setTimeout: (work: () => void, delay: number) => timers.push({ work, delay }), clearTimeout: () => {}
		});
		const queued = timers.length;
		hidden.effects[0]();
		expect(timers).toHaveLength(queued);
		const shown = listeners.get('visibilitychange')!;
		expect(shown).toBeDefined();
		expect(hidden.calls).toEqual(['readSessionBinding', 'readTrackRequests']);
		away.visibilityState = 'visible';
		shown();
		await flush();
		expect(hidden.calls).toEqual(['readSessionBinding', 'readTrackRequests', 'readTrackRequests']);
	});

	/** Timers and a clock for the reset effect, starting `offset` ms from the spent quota's reset. */
	function resetClock(offset: number) {
		const timers: { work: () => void; delay: number }[] = [];
		const clock = { now: SPENT.quota.resets_at * 1000 + offset };
		return { timers, clock, extra: {
			Date: { now: () => clock.now }, clearTimeout: () => {},
			setTimeout: (work: () => void, delay: number) => timers.push({ work, delay })
		} };
	}

	it('withdraws a 402 refusal and its paywall when a same-session refresh after the reset shows allowance', async () => {
		// Another tab spent the last request: the server refuses this one and the follow-up read shows it.
		let reads = 0, reset = false;
		const fresh = { ...SUMMARY, quota: { limit: 5, used: 0, remaining: 5, resets_at: 1_798_761_600 } };
		const { timers, clock, extra } = resetClock(-5_000);
		const { page, effects, withdrawPaywall } = await mount({
			readTrackRequests: () => Promise.resolve(reset ? fresh : ++reads === 1 ? SUMMARY : SPENT),
			readTrackRequestRelease: () => Promise.resolve(RELEASE),
			createTrackRequest: () => Promise.reject(new ApiError(402, 'plan_limit_exceeded', 'limit'))
		}, extra);
		await page.openRelease({ mbid: RELEASE_MBID });
		await page.ask('recording', TRACK_MBID, 'Coral', RELEASE.tracks[0]);
		expect(page.read().actionError).toMatch(/month/);
		expect(page.read()).toMatchObject({ summary: SPENT, limitHit: true, release: RELEASE });
		expect(withdrawPaywall).not.toHaveBeenCalled();

		effects[0]();
		reset = true;
		clock.now += 5_001;
		timers.at(-1)!.work();
		await flush();
		expect(page.read()).toMatchObject({ summary: fresh, limitHit: false, actionError: '', release: RELEASE });
		expect(withdrawPaywall).toHaveBeenCalledExactlyOnceWith('track_requests_month');
	});

	it('re-arms the reset refresh once a minute after a failed refresh, then applies the retry', async () => {
		const { timers, clock, extra } = resetClock(1);
		let fail = true;
		let reads = 0;
		const { page, effects } = await mount({
			readTrackRequests: () => ++reads === 1 ? Promise.resolve(SPENT)
				: fail ? Promise.reject(new ApiError(503, 'unavailable', 'Down')) : Promise.resolve(SUMMARY)
		}, extra);
		effects[0]();
		await flush();
		expect(reads).toBe(2);
		expect(page.read()).toMatchObject({ summary: SPENT, error: '' });
		expect(timers.at(-1)?.delay).toBe(60_000);

		fail = false;
		clock.now += 60_000;
		timers.at(-1)!.work();
		await flush();
		expect(reads).toBe(3);
		expect(page.read().summary).toEqual(SUMMARY);
	});

	it('hides the summary, release and request buttons when the switch-off check fails in transport, until a bound read', async () => {
		let enabled = true;
		const hit = { mbid: RELEASE_MBID, title: 'Low Tide', artist_name: null, year: null };
		const blocked = () => Promise.reject(new TypeError('Failed to fetch'));
		const { page, calls } = await mount({
			readTrackRequests: () => enabled ? Promise.resolve(SUMMARY) : blocked(),
			searchTrackRequestReleases: () => enabled ? Promise.resolve([hit]) : blocked(),
			readTrackRequestRelease: () => Promise.resolve(RELEASE),
			createTrackRequest: blocked
		});
		page.type('low tide');
		await page.search({ preventDefault() {} });
		await page.openRelease(hit);
		enabled = false;
		await page.ask('recording', TRACK_MBID, 'Coral', RELEASE.tracks[0]);
		expect(calls.slice(-2)).toEqual(['createTrackRequest', 'readTrackRequests']);
		expect(page.read()).toMatchObject({ summary: null, results: null, release: null, error: expect.stringMatching(/Reload/) });

		// A cross-origin preflight refused by a switched-off flag looks the same after a search.
		// The flag is on at mount, so the search is what meets the switch-off.
		enabled = true;
		const again = await mount({ readTrackRequests: () => enabled ? Promise.resolve(SUMMARY) : blocked(), searchTrackRequestReleases: blocked });
		expect(again.page.read().summary).toEqual(SUMMARY);
		enabled = false;
		again.page.type('low tide');
		await again.page.search({ preventDefault() {} });
		expect(again.calls.slice(-2)).toEqual(['searchTrackRequestReleases', 'readTrackRequests']);
		expect(again.page.read()).toMatchObject({ summary: null, error: expect.stringMatching(/Reload/) });
		enabled = true;
		again.page.window('pageshow', { persisted: true });
		await flush();
		expect(again.page.read()).toMatchObject({ summary: SUMMARY, error: '' });
	});

	it('re-binds and reloads when Back restores the page from the back-forward cache', async () => {
		const next = `${'c'.repeat(42)}A`;
		let server = BINDING;
		const { page, sent } = await mount({
			readSessionBinding: () => Promise.resolve(server),
			readTrackRequests: () => Promise.resolve({ ...SUMMARY, binding: server })
		});
		page.type('low tide');
		page.window('pagehide');
		expect(page.read()).toMatchObject({ summary: null, query: '', error: 'Track requests aren’t available right now.' });
		page.window('pageshow', { persisted: false });
		await flush();
		expect(sent).toHaveLength(2);

		server = next;
		page.window('pageshow', { persisted: true });
		await flush();
		expect(sent.slice(-2)).toEqual([['readSessionBinding', undefined], ['readTrackRequests', next]]);
		expect(page.read()).toMatchObject({ summary: { ...SUMMARY, binding: next }, error: '' });
	});

	it('closes a 402 quota prompt when the page clears on leave, so Back never restores it', async () => {
		let reads = 0;
		const { page, withdrawPaywall } = await mount({
			readTrackRequests: () => Promise.resolve(++reads === 1 || reads > 2 ? SUMMARY : SPENT),
			readTrackRequestRelease: () => Promise.resolve(RELEASE),
			createTrackRequest: () => Promise.reject(new ApiError(402, 'plan_limit_exceeded', 'limit'))
		});
		await page.openRelease({ mbid: RELEASE_MBID });
		await page.ask('recording', TRACK_MBID, 'Coral', RELEASE.tracks[0]);
		expect(page.read()).toMatchObject({ limitHit: true });
		expect(withdrawPaywall).not.toHaveBeenCalled();

		page.window('pagehide');
		expect(withdrawPaywall).toHaveBeenCalledExactlyOnceWith('track_requests_month');
		page.window('pageshow', { persisted: true });
		await flush();
		expect(withdrawPaywall).toHaveBeenLastCalledWith('track_requests_month');
		expect(page.read()).toMatchObject({ summary: SUMMARY, limitHit: false, error: '' });
	});
});
