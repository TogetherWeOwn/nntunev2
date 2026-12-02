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
	setStatus(row: { id: string; title: string }, next: string): Promise<void>;
	read(): { queue: unknown[] | null; plans: Plan[]; error: string; request: unknown };
};

const ROW = { id: 'r1', kind: 'release', mbid: 'm1', title: 'Low Tide', artist_name: null, status: 'open', created_at: 0, resolved_at: null, supporters: 2 };
const PLANS = [{ plan_id: 'pro', enabled: false, monthly_quota: 0, updated_at: 0 }];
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
	const fence = { isCurrent: () => true, run: async <T>(work: () => T) => work() };
	let mounted: (() => void) | undefined;
	class ApiClient {
		constructor() {
			for (const [name, send] of Object.entries(api))
				(this as unknown as Record<string, Call>)[name] = (...args) => { calls.push(name); return send(...args); };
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
		return { savePlan, setStatus, read: () => ({ queue, plans, error, request }) };
	`)(...Object.values(bindings)) as Page;
	mounted?.();
	await flush();
	return { page, calls };
}

const unavailable = 'Track requests are unavailable. Reload this page to check access again.';

describe('admin track-request page', () => {
	it('hides the controls on a stale-session 404 from a plan save and sends the write once', async () => {
		const { page, calls } = await mount({
			readAdminTrackRequests: () => Promise.resolve([ROW]),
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
			readAdminTrackRequests: () => Promise.resolve([ROW]),
			readAdminPlanFeatures: () => Promise.resolve(PLANS),
			setAdminTrackRequestStatus: stale
		});
		await page.setStatus(ROW, 'fulfilled');
		await page.setStatus(ROW, 'fulfilled');

		expect(page.read()).toMatchObject({ queue: null, plans: [], error: unavailable });
		expect(calls).toEqual(['readAdminTrackRequests', 'readAdminPlanFeatures', 'setAdminTrackRequestStatus']);
	});
});
