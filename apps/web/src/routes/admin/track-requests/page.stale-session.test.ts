import { describe, expect, it } from 'vitest';
import ts from 'typescript';
import { ApiError, isTrackRequestQuota, TRACK_REQUEST_QUOTA_MAX, TRACK_REQUEST_QUOTA_UNLIMITED } from '#lib/api/client.js';
import { LIBRARY_AUTH_TRANSITION_KEY } from '#lib/library/cache.js';
import { TRACK_REQUEST_STATUS_LABELS } from '#lib/trackRequests.js';

const sources = import.meta.glob('./+page.svelte', {
	query: '?raw', import: 'default', eager: true
}) as Record<string, string>;

type Call = (...args: unknown[]) => Promise<unknown>;
type Plan = { plan_id: string; enabled: boolean; monthly_quota: number | null; revision: number; draftEnabled: boolean; draft: string; error: string };
type Page = {
	setStatus(row: { id: string; title: string; status: string }, next: string): Promise<void>;
	read(): {
		queue: { id: string; status: string }[] | null; plans: Plan[]; error: string; request: unknown;
		queueError: string; plansError: string; unsettled: string[]; usage: unknown; usageError: string;
	};
	attr(expression: string, plan?: Plan, row?: unknown, value?: unknown): unknown;
};

const ROW = { id: 'r1', kind: 'release', mbid: 'm1', title: 'Low Tide', artist_name: null, status: 'open', created_at: 0, resolved_at: null, supporters: 2, revision: 7 };
const BINDING = `${'b'.repeat(42)}A`;
const OTHER = `${'c'.repeat(42)}A`;
const PLAN = { plan_id: 'pro', enabled: false, monthly_quota: 0, updated_at: 0, revision: 2 };
const QUEUE = () => Promise.resolve({ requests: [ROW], binding: BINDING });
const PLANS = (plan: object = PLAN, binding = BINDING) => () => Promise.resolve({ plans: [plan], binding });
const stale = () => Promise.reject(new ApiError(404, 'not_found', 'Not found'));
const replaced = () => Promise.reject(new ApiError(412, 'request_failed', 'session binding mismatch'));
const down = () => Promise.reject(new ApiError(503, 'unavailable', 'Down'));
const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

async function mount(api: Record<string, Call>) {
	api = { readSessionBinding: () => Promise.resolve(BINDING), ...api };
	const source = sources['./+page.svelte'];
	const start = source.indexOf('>', source.indexOf('<script')) + 1;
	const parsed = ts.createSourceFile('admin.ts', source.slice(start, source.indexOf('</script', start)), ts.ScriptTarget.Latest, true);
	const body = parsed.statements.filter((node) => !ts.isImportDeclaration(node)).map((node) => node.getText(parsed)).join('\n');
	const compiled = ts.transpileModule(body, {
		compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext }
	}).outputText;
	const calls: string[] = [];
	const sent: unknown[][] = [];
	const bases: string[] = [];
	const fence = { isCurrent: () => true, run: async <T>(work: () => T) => work() };
	let mounted: (() => void) | undefined;
	class ApiClient {
		constructor({ baseUrl, session }: { baseUrl: string; session: { binding?: string } }) {
			bases.push(baseUrl);
			for (const [name, send] of Object.entries(api))
				(this as unknown as Record<string, Call>)[name] = (...args) => {
					calls.push(name);
					sent.push([name, session.binding, ...args.slice(0, -1)]);
					return send(...args);
				};
		}
	}
	const owner = {
		session: fence,
		isCurrent: fence.isCurrent,
		get api() { return new ApiClient({ baseUrl: '', session: {} }); },
		boundApi: (binding?: string, baseUrl = '') => new ApiClient({ baseUrl, session: { binding } })
	};
	const bindings = {
		ApiError, isTrackRequestQuota, TRACK_REQUEST_QUOTA_MAX, TRACK_REQUEST_QUOTA_UNLIMITED, TRACK_REQUEST_STATUS_LABELS,
		LIBRARY_AUTH_TRANSITION_KEY,
		listener: { onSwitch: () => () => {}, acquire: async () => owner },
		onMount: (work: () => void) => { mounted = work; },
		document: { activeElement: null },
		$state: Object.assign(<T>(value: T) => value, { raw: <T>(value: T) => value })
	};
	const page = new Function(...Object.keys(bindings), `
		${compiled}
		return {
			setStatus, read: () => ({ queue, plans, error, request, queueError, plansError, unsettled, usage, usageError }),
			attr: (expression, plan, row, value) => eval(expression)
		};
	`)(...Object.values(bindings)) as Page;
	mounted?.();
	await flush();
	return { page, calls, sent, bases, source };
}

function tag(source: string, marker: string): string {
	const from = source.lastIndexOf('<', source.indexOf(marker));
	let depth = 0;
	for (let at = from; at < source.length; at++) {
		if (source[at] === '{') depth++;
		else if (source[at] === '}') depth--;
		else if (source[at] === '>' && depth === 0) return source.slice(from, at + 1);
	}
	throw new Error(`no tag for ${marker}`);
}

function windowHandler(source: string, name: string): string {
	const window = tag(source, '<svelte:window');
	const start = window.indexOf(`${name}={`), from = start + name.length + 2;
	let depth = 1, at = from;
	while (start >= 0 && depth && at < window.length) depth += ({ '{': 1, '}': -1 } as Record<string, number>)[window[at++]] ?? 0;
	return start < 0 ? '() => {}' : window.slice(from, at - 1);
}

function attribute(source: string, marker: string, name: string): string {
	const match = tag(source, marker).match(new RegExp(`\\s${name}=\\{(.+?)\\}(?=\\s|/?>)`, 's'));
	if (!match) throw new Error(`no ${name} near ${marker}`);
	return match[1];
}

function planForm(page: Page, source: string, plan: () => Plan) {
	const at = (marker: string, name: string) => attribute(source, marker, name);
	const edit = (marker: string, lock: string, bound: string, handler: string, value: unknown) => {
		if (page.attr(at(marker, lock), plan())) return false;
		page.attr(`${at(marker, bound)} = value`, plan(), undefined, value);
		(page.attr(at(marker, handler), plan()) as () => void)();
		return true;
	};
	return {
		check: (value: boolean) => edit('type="checkbox"', 'disabled', 'bind:checked', 'onchange', value),
		type: (text: string) => edit('inputmode="numeric"', 'readonly', 'bind:value', 'oninput', text),
		submit: () => (page.attr(at('<form', 'onsubmit'), plan()) as (event: object) => Promise<void>)({ preventDefault() {} }),
		saveDisabled: () => page.attr(at('aria-label={`Save', 'aria-disabled'), plan())
	};
}

const unavailable = 'Track requests are unavailable. Reload this page to check access again.';
const sessionChanged = 'Your session changed. Reload this page to continue.';
const cleared = { queue: null, plans: [], unsettled: [], plansError: '', queueError: '' };

describe('admin track-request page', () => {
	it('talks to the API on its own origin', async () => {
		const { bases } = await mount({ readAdminTrackRequests: QUEUE, readAdminPlanFeatures: PLANS() });
		expect(bases).toEqual(['', '', '']);
	});

	it('hides the controls on a stale-session 404 from a plan save and sends the write once', async () => {
		const { page, calls, source } = await mount({
			readAdminTrackRequests: QUEUE,
			readAdminPlanFeatures: PLANS(),
			writeAdminPlanFeature: stale
		});
		const [plan] = page.read().plans;
		const form = planForm(page, source, () => plan);
		form.check(true);
		form.type('5');
		await form.submit();
		await form.submit();

		expect(page.read()).toMatchObject({ queue: null, plans: [], error: unavailable });
		expect(calls.filter((name) => name === 'writeAdminPlanFeature')).toHaveLength(1);
	});

	it('hides the controls on a stale-session 404 from a status change and sends the write once', async () => {
		const { page, calls } = await mount({
			readAdminTrackRequests: QUEUE,
			readAdminPlanFeatures: PLANS(),
			setAdminTrackRequestStatus: stale
		});
		await page.setStatus(ROW, 'fulfilled');
		await page.setStatus(ROW, 'fulfilled');

		expect(page.read()).toMatchObject({ queue: null, plans: [], error: unavailable });
		expect(calls).toEqual(['readSessionBinding', 'readAdminTrackRequests', 'readAdminPlanFeatures', 'setAdminTrackRequestStatus']);
	});

	it('locks a plan’s checkbox and quota field while its save is pending', async () => {
		const { page, source, sent } = await mount({
			readAdminTrackRequests: QUEUE,
			readAdminPlanFeatures: PLANS(),
			writeAdminPlanFeature: () => new Promise(() => {})
		});
		const [plan] = page.read().plans;
		const form = planForm(page, source, () => plan);
		expect(form.saveDisabled()).toBe(true);
		expect([form.check(true), form.type('5')]).toEqual([true, true]);
		expect(form.saveDisabled()).toBe(false);
		void form.submit();
		await flush();
		expect(sent).toContainEqual(['writeAdminPlanFeature', BINDING, 'pro', { enabled: true, monthly_quota: 5, expected_revision: 2 }]);

		expect([form.check(false), form.type('9')]).toEqual([false, false]);
		expect(plan).toMatchObject({ draftEnabled: true, draft: '5' });
	});

	it('sends the shown row’s status and revision under the queue binding and keeps the row locked until a reload', async () => {
		let reads = 0;
		const { page, sent } = await mount({
			readAdminTrackRequests: () => ++reads === 1 ? QUEUE() : down(),
			readAdminPlanFeatures: PLANS(),
			setAdminTrackRequestStatus: () => Promise.resolve('declined')
		});
		await page.setStatus(ROW, 'declined');
		expect(sent).toContainEqual(['setAdminTrackRequestStatus', BINDING, 'r1', 'declined', expect.objectContaining({ status: 'open', revision: 7 })]);
		expect(page.read().queue).toMatchObject([{ id: 'r1', status: 'declined' }]);
		expect(page.read()).toMatchObject({ unsettled: ['r1'], queueError: 'Couldn’t refresh the queue. Reload to see current statuses.' });
	});

	it('locks a row after an unconfirmed write until the queue reloads', async () => {
		let reloads: () => Promise<unknown> = down;
		let reads = 0;
		const { page, calls, source } = await mount({
			readAdminTrackRequests: () => ++reads === 1 ? QUEUE() : reloads(),
			readAdminPlanFeatures: PLANS(),
			setAdminTrackRequestStatus: () => Promise.reject(new ApiError(409, 'conflict', 'changed'))
		});
		const actions = attribute(source, 'aria-label={`${action.label}', 'aria-disabled');
		await page.setStatus(ROW, 'declined');
		expect(page.read().unsettled).toEqual(['r1']);
		expect(page.attr(actions, undefined, ROW)).toBe(true);
		await page.setStatus(ROW, 'fulfilled');
		expect(calls.filter((name) => name === 'setAdminTrackRequestStatus')).toHaveLength(1);

		reloads = QUEUE;
		await page.setStatus({ ...ROW, id: 'r2' }, 'declined');
		expect(page.read().unsettled).toEqual([]);
		expect(page.attr(actions, undefined, ROW)).toBe(false);
	});

	it('locks a plan after a stale-revision 409, re-reads it and saves again from the fresh revision', async () => {
		let plan = PLAN;
		let writes = 0;
		const { page, source, sent, calls } = await mount({
			readAdminTrackRequests: QUEUE,
			readAdminPlanFeatures: () => PLANS(plan)(),
			writeAdminPlanFeature: () => {
				if (++writes > 1) return Promise.resolve({ enabled: true, monthly_quota: 8 });
				plan = { ...PLAN, enabled: true, monthly_quota: 3, revision: 3 };
				return Promise.reject(new ApiError(409, 'conflict', 'changed'));
			}
		});
		const form = planForm(page, source, () => page.read().plans[0]);
		form.check(true);
		form.type('5');
		await form.submit();

		expect(calls.slice(-2)).toEqual(['writeAdminPlanFeature', 'readAdminPlanFeatures']);
		expect(page.read().plansError).toBe('The pro plan wasn’t saved: it changed elsewhere. Check its current values before saving again.');
		expect(page.read().plans[0]).toMatchObject({ enabled: true, monthly_quota: 3, revision: 3, draftEnabled: true, draft: '3' });

		expect(form.type('8')).toBe(true);
		await form.submit();
		expect(sent.filter(([name]) => name === 'writeAdminPlanFeature').map((call) => call[3])).toEqual([
			{ enabled: true, monthly_quota: 5, expected_revision: 2 },
			{ enabled: true, monthly_quota: 8, expected_revision: 3 }
		]);
	});

	it('reads the queue after an album is published during another change, once that change is answered', async () => {
		let save: (saved: object) => void = () => {};
		const { page, calls, source } = await mount({
			readAdminTrackRequests: QUEUE, readAdminPlanFeatures: PLANS(),
			writeAdminPlanFeature: () => new Promise((resolve) => { save = resolve; })
		});
		const form = planForm(page, source, () => page.read().plans[0]);
		form.check(true);
		form.type('5');
		void form.submit();
		await flush();
		(page.attr(attribute(source, '<AlbumUpload', 'onpublished')) as () => void)();
		await flush();
		expect(calls.at(-1)).toBe('writeAdminPlanFeature');
		save({ enabled: true, monthly_quota: 5 });
		await flush();
		expect(calls.slice(4)).toEqual(['readAdminTrackRequests', 'readAdminPlanFeatures']);
	});

	it('does not read the queue for an album published during another change once the page is hidden', async () => {
		let save: (saved: object) => void = () => {};
		const { page, calls, source } = await mount({
			readAdminTrackRequests: QUEUE, readAdminPlanFeatures: PLANS(),
			writeAdminPlanFeature: () => new Promise((resolve) => { save = resolve; })
		});
		const form = planForm(page, source, () => page.read().plans[0]);
		form.type('5');
		void form.submit();
		await flush();
		(page.attr(attribute(source, '<AlbumUpload', 'onpublished')) as () => void)();
		(page.attr(windowHandler(source, 'onpagehide')) as () => void)();
		save({ enabled: false, monthly_quota: 5 });
		await flush();
		expect(calls.at(-1)).toBe('writeAdminPlanFeature');
		expect(page.read()).toMatchObject({ ...cleared, request: undefined });
	});

	it('saves the unlimited allowance as -1 from the Unlimited checkbox and shows it as unlimited', async () => {
		const { page, source, sent } = await mount({
			readAdminTrackRequests: QUEUE,
			readAdminPlanFeatures: PLANS(),
			writeAdminPlanFeature: () => Promise.resolve({ enabled: true, monthly_quota: -1 })
		});
		const [plan] = page.read().plans;
		const form = planForm(page, source, () => plan);
		form.check(true);
		const toggle = page.attr(attribute(source, 'checked={plan.draft === UNLIMITED}', 'onchange'), plan) as (event: object) => void;
		toggle({ currentTarget: { checked: true } });
		expect(plan.draft).toBe('-1');
		await form.submit();
		expect(sent).toContainEqual(['writeAdminPlanFeature', BINDING, 'pro', { enabled: true, monthly_quota: -1, expected_revision: 2 }]);
		expect(plan).toMatchObject({ monthly_quota: -1, draft: '-1' });
		toggle({ currentTarget: { checked: false } });
		expect(plan.draft).toBe('0');
	});

	it('reads one member’s usage under the session binding and reports an unknown member', async () => {
		const usage = { user_id: 'u1', used: 2, limit: 5, period_start: 1_700_000_000, period_end: 1_702_592_000 };
		let answer: () => Promise<unknown> = () => Promise.resolve(usage);
		const { page, source, sent } = await mount({
			readAdminTrackRequests: QUEUE, readAdminPlanFeatures: PLANS(), readAdminTrackRequestUsage: () => answer()
		});
		const lookup = page.attr(attribute(source, 'onsubmit={lookup}', 'onsubmit')) as (event: object) => Promise<void>;
		page.attr('memberId = value', undefined, undefined, ' u1 ');
		await lookup({ preventDefault() {} });
		expect(sent).toContainEqual(['readAdminTrackRequestUsage', BINDING, 'u1']);
		expect(page.read()).toMatchObject({ usage, usageError: '' });

		answer = () => Promise.reject(new ApiError(422, 'validation_failed', 'no member has that id'));
		await lookup({ preventDefault() {} });
		expect(page.read()).toMatchObject({ usage: null, usageError: 'No member has that ID.', queue: [ROW] });
	});

	it.each([
		['status write', { setAdminTrackRequestStatus: replaced }],
		['plan write', { writeAdminPlanFeature: replaced }]
	])('clears the queue and plan drafts on a replaced session from a %s without re-reading', async (_name, write) => {
		const { page, calls, source } = await mount({ readAdminTrackRequests: QUEUE, readAdminPlanFeatures: PLANS(), ...write });
		const [plan] = page.read().plans;
		const form = planForm(page, source, () => plan);
		form.type('5');
		if ('setAdminTrackRequestStatus' in write) await page.setStatus(ROW, 'declined');
		else await form.submit();

		expect(page.read()).toMatchObject({ ...cleared, error: sessionChanged });
		expect(calls.slice(3)).toHaveLength(1);
		await form.submit();
		expect(calls.slice(3)).toHaveLength(1);
	});

	it('reads the binding first, sends it on every read and clears on a 412 queue read', async () => {
		const { sent } = await mount({ readAdminTrackRequests: QUEUE, readAdminPlanFeatures: PLANS() });
		expect(sent).toEqual([['readSessionBinding', undefined], ['readAdminTrackRequests', BINDING], ['readAdminPlanFeatures', BINDING]]);
		const { page } = await mount({ readAdminTrackRequests: replaced, readAdminPlanFeatures: PLANS() });
		expect(page.read()).toMatchObject({ ...cleared, error: sessionChanged });
	});

	it('clears the page when the plans are read under another session than the queue', async () => {
		const { page } = await mount({ readAdminTrackRequests: QUEUE, readAdminPlanFeatures: PLANS(PLAN, OTHER) });
		expect(page.read()).toMatchObject({ ...cleared, error: sessionChanged });
	});

	it('re-binds and reloads the queue and plans when Back restores the page from the back-forward cache', async () => {
		let server = BINDING;
		const { page, sent, source } = await mount({
			readSessionBinding: () => Promise.resolve(server),
			readAdminTrackRequests: () => Promise.resolve({ requests: [ROW], binding: server }),
			readAdminPlanFeatures: () => Promise.resolve({ plans: [PLAN], binding: server })
		});
		const fire = (name: string, event = {}) => (page.attr(windowHandler(source, name)) as (event: object) => void)(event);
		fire('onpagehide');
		fire('onpageshow', { persisted: false });
		expect(page.read()).toMatchObject({ queue: null, plans: [], error: expect.any(String) });
		server = OTHER;
		fire('onpageshow', { persisted: true });
		await flush();
		expect(sent.slice(-3)).toEqual([['readSessionBinding', undefined], ['readAdminTrackRequests', OTHER], ['readAdminPlanFeatures', OTHER]]);
		expect(page.read()).toMatchObject({ queue: [ROW], error: '', plans: [expect.objectContaining({ plan_id: 'pro' })] });
	});
});
