import { describe, expect, it } from 'vitest';
import ts from 'typescript';
import { ApiError, isTrackRequestQuota, TRACK_REQUEST_QUOTA_MAX } from '#lib/api/client.js';
import { LIBRARY_AUTH_TRANSITION_KEY } from '#lib/library/cache.js';
import { TRACK_REQUEST_STATUS_LABELS } from '#lib/trackRequests.js';

// Run the real page script with a stubbed API and auth fence; rendering follows
// `queue`/`plans`, so clearing them means the controls are gone.
const sources = import.meta.glob('./+page.svelte', {
	query: '?raw', import: 'default', eager: true
}) as Record<string, string>;

type Call = (...args: unknown[]) => Promise<unknown>;
type Plan = { plan_id: string; enabled: boolean; monthly_quota: number | null; draftEnabled: boolean; draft: string; error: string };
type Page = {
	savePlan(event: { preventDefault(): void }, plan: Plan): void;
	setStatus(row: { id: string; title: string; status: string }, next: string): Promise<void>;
	read(): { queue: { id: string; status: string }[] | null; plans: Plan[]; error: string; request: unknown; queueError: string; unsettled: string[] };
	/** Evaluate a markup attribute expression in the page's scope. */
	attr(expression: string, plan?: Plan, row?: unknown): unknown;
};

const ROW = { id: 'r1', kind: 'release', mbid: 'm1', title: 'Low Tide', artist_name: null, status: 'open', created_at: 0, resolved_at: null, supporters: 2 };
const PLANS = [{ plan_id: 'pro', enabled: false, monthly_quota: 0, updated_at: 0 }];
const BINDING = `${'b'.repeat(42)}A`;
const QUEUE = () => Promise.resolve({ requests: [ROW], binding: BINDING });
const stale = () => Promise.reject(new ApiError(404, 'not_found', 'Not found'));
const flush = () => new Promise((resolve) => setTimeout(resolve, 0));
const event = { preventDefault() {} };

async function mount(api: Record<string, Call>) {
	const source = sources['./+page.svelte'];
	const start = source.indexOf('>', source.indexOf('<script')) + 1;
	const parsed = ts.createSourceFile('admin.ts', source.slice(start, source.indexOf('</script', start)), ts.ScriptTarget.Latest, true);
	const body = parsed.statements.filter((node) => !ts.isImportDeclaration(node)).map((node) => node.getText(parsed)).join('\n');
	const compiled = ts.transpileModule(body, {
		compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext }
	}).outputText;
	const calls: string[] = [];
	const sent: unknown[][] = [];
	const fence = { isCurrent: () => true, run: async <T>(work: () => T) => work() };
	let mounted: (() => void) | undefined;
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
		ApiClient, ApiError, isTrackRequestQuota, TRACK_REQUEST_QUOTA_MAX, TRACK_REQUEST_STATUS_LABELS,
		LIBRARY_AUTH_TRANSITION_KEY, PUBLIC_API_BASE_URL: 'https://api.example.test',
		observeAccountSession: () => ({ prepare() {}, capture: async () => fence, dispose() {} }),
		subscribeLocalAuthTransition: () => () => {},
		onMount: (work: () => void) => { mounted = work; },
		document: { activeElement: null },
		$state: Object.assign(<T>(value: T) => value, { raw: <T>(value: T) => value })
	};
	const page = new Function(...Object.keys(bindings), `
		${compiled}
		return {
			savePlan, setStatus, read: () => ({ queue, plans, error, request, queueError, unsettled }),
			attr: (expression, plan, row) => eval(expression)
		};
	`)(...Object.values(bindings)) as Page;
	mounted?.();
	await flush();
	return { page, calls, sent, source: sources['./+page.svelte'] };
}

/** The attribute expression on the element whose opening tag contains `marker`. */
function attribute(source: string, marker: string, name: string): string {
	const at = source.indexOf(marker);
	const tag = source.slice(source.lastIndexOf('<', at), source.indexOf('>', source.indexOf('}', at)) + 1);
	const match = tag.match(new RegExp(`\\s${name}=\\{(.+?)\\}(?=\\s|/?>)`));
	if (!match) throw new Error(`no ${name} near ${marker}`);
	return match[1];
}

const unavailable = 'Track requests are unavailable. Reload this page to check access again.';

describe('admin track-request page', () => {
	it('hides the controls on a stale-session 404 from a plan save and sends the write once', async () => {
		const { page, calls } = await mount({
			readAdminTrackRequests: QUEUE,
			readAdminPlanFeatures: () => Promise.resolve(PLANS),
			writeAdminPlanFeature: stale
		});
		const [plan] = page.read().plans;
		plan.draftEnabled = true;
		plan.draft = '5';

		page.savePlan(event, plan);
		await flush();
		page.savePlan(event, plan);
		await flush();

		expect(page.read()).toMatchObject({ queue: null, plans: [], error: unavailable });
		expect(calls.filter((name) => name === 'writeAdminPlanFeature')).toHaveLength(1);
	});

	it('hides the controls on a stale-session 404 from a status change and sends the write once', async () => {
		const { page, calls } = await mount({
			readAdminTrackRequests: QUEUE,
			readAdminPlanFeatures: () => Promise.resolve(PLANS),
			setAdminTrackRequestStatus: stale
		});
		await page.setStatus(ROW, 'fulfilled');
		await page.setStatus(ROW, 'fulfilled');

		expect(page.read()).toMatchObject({ queue: null, plans: [], error: unavailable });
		expect(calls).toEqual(['readAdminTrackRequests', 'readAdminPlanFeatures', 'setAdminTrackRequestStatus']);
	});

	it('locks the plan controls while a save is pending', async () => {
		const { page, source } = await mount({
			readAdminTrackRequests: QUEUE,
			readAdminPlanFeatures: () => Promise.resolve(PLANS),
			writeAdminPlanFeature: () => new Promise(() => {})
		});
		const disabled = attribute(source, 'type="checkbox"', 'disabled');
		const readonly = attribute(source, 'inputmode="numeric"', 'readonly');
		const [plan] = page.read().plans;
		expect([page.attr(disabled, plan), page.attr(readonly, plan)]).toEqual([false, false]);
		plan.draftEnabled = true;
		plan.draft = '5';
		page.savePlan(event, plan);
		await flush();
		expect([page.attr(disabled, plan), page.attr(readonly, plan)]).toEqual([true, true]);
	});

	it('sends the expected status under the queue binding and applies a confirmed status at once', async () => {
		let reads = 0;
		const { page, sent } = await mount({
			readAdminTrackRequests: () => ++reads === 1 ? QUEUE() : Promise.reject(new ApiError(503, 'unavailable', 'Down')),
			readAdminPlanFeatures: () => Promise.resolve(PLANS),
			setAdminTrackRequestStatus: () => Promise.resolve('declined')
		});
		await page.setStatus(ROW, 'declined');
		expect(sent).toContainEqual(['setAdminTrackRequestStatus', BINDING, 'r1', 'declined', 'open']);
		expect(page.read().queue).toMatchObject([{ id: 'r1', status: 'declined' }]);
		expect(page.read()).toMatchObject({ unsettled: [], queueError: 'Couldn’t refresh the queue. Reload to see current statuses.' });
	});

	it('locks a row after an unconfirmed write until the queue reloads', async () => {
		let reloads: () => Promise<unknown> = () => Promise.reject(new ApiError(503, 'unavailable', 'Down'));
		let reads = 0;
		const { page, calls, source } = await mount({
			readAdminTrackRequests: () => ++reads === 1 ? QUEUE() : reloads(),
			readAdminPlanFeatures: () => Promise.resolve(PLANS),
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
});
