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
		const again = await mount({ readTrackRequests: () => enabled ? Promise.resolve(SUMMARY) : blocked(), searchTrackRequestReleases: blocked });
		enabled = false;
		again.page.type('low tide');
		await again.page.search({ preventDefault() {} });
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
