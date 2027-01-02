import { afterEach, describe, expect, it, vi } from 'vitest';
import ts from 'typescript';
import { ADMIN_INVITE_BATCH_MAX, ApiClient as RealApiClient, ApiError, INVITE_POLICY_BOUNDS, isInvitePolicyValue } from '#lib/api/client.js';
import { observeAccountSession } from '#lib/auth-fence.js';
import { LIBRARY_AUTH_TRANSITION_KEY } from '#lib/library/cache.js';

const sources = import.meta.glob('./+page.svelte', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;
const unavailable = 'Invite creation is unavailable. Reopen this page to check admin access.';
// The preview's request owner is not a 22-character id, so its invites fail the ledger's row check.
const ROW = { id: 1, status: 'active', issued_by: 'preview-request-owner', expires_at: 1_900_000_000 };

function freshBrowser() {
	const entries: Record<string, string> = Object.create(null);
	vi.stubGlobal('window', Object.assign(new EventTarget(), {
		localStorage: Object.assign(entries, {
			setItem: (key: string, value: string) => void Reflect.set(entries, key, value),
			removeItem: (key: string) => void Reflect.deleteProperty(entries, key),
			getItem: (key: string) => entries[key] ?? null
		})
	}));
	vi.stubGlobal('caches', { keys: async () => [], open: async () => true, delete: async () => true });
	vi.stubGlobal('document', { activeElement: null, baseURI: 'https://example.test/', location: { origin: 'https://example.test' } });
}

async function signInThenOpen(adminRead: () => Response) {
	freshBrowser();
	// The normal email-link sign-in, through the same mutation path the magic page uses.
	await new RealApiClient({ baseUrl: '', fetchFn: async () => Response.json({ email: 'owner@example.test' }) }).finishMagicLink('token');

	const source = sources['./+page.svelte'];
	const start = source.indexOf('>', source.indexOf('<script')) + 1;
	const parsed = ts.createSourceFile('issue.ts', source.slice(start, source.indexOf('</script', start)), ts.ScriptTarget.Latest, true);
	const body = parsed.statements.filter((node) => !ts.isImportDeclaration(node)).map((node) => node.getText(parsed)).join('\n');
	const compiled = ts.transpileModule(body, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText;
	const requests: string[] = [];
	const fetchFn = vi.fn(async (url: string | URL | Request) => {
		requests.push(String(url));
		return adminRead();
	});
	class ApiClient extends RealApiClient {
		constructor(options: ConstructorParameters<typeof RealApiClient>[0]) { super({ ...options, fetchFn: fetchFn as typeof fetch }); }
	}
	let mounted: (() => void) | undefined;
	const listener = {
		onSwitch: () => () => {},
		acquire: async () => ({ session: await observeAccountSession(() => {}).capture(), api: new ApiClient({ baseUrl: '' }) })
	};
	const bindings = {
		listener,
		ADMIN_INVITE_BATCH_MAX, ApiClient, ApiError, INVITE_POLICY_BOUNDS, isInvitePolicyValue, observeAccountSession,
		LIBRARY_AUTH_TRANSITION_KEY, PUBLIC_API_BASE_URL: '', tick: () => Promise.resolve(), beforeNavigate: () => {},
		subscribeLocalAuthTransition: () => () => {}, onMount: (work: () => void) => { mounted = work; },
		$state: Object.assign(<T>(value: T) => value, { raw: <T>(value: T) => value })
	};
	const page = new Function(...Object.keys(bindings), `
		${compiled}
		return { read: () => ({ usable: owner !== undefined && !error, error, request }) };
	`)(...Object.values(bindings)) as { read(): { usable: boolean; error: string; request: unknown } };
	mounted?.();
	await vi.waitFor(() => { expect(requests).toEqual(['/v1/admin/invites']); expect(page.read().request).toBeUndefined(); });
	return page.read();
}

afterEach(() => vi.unstubAllGlobals());

describe('invite issue page right after a normal sign-in', () => {
	it('opens the form when the admin read succeeds, whatever issued the ledger rows', async () => {
		expect(await signInThenOpen(() => Response.json({ invites: [ROW] }))).toMatchObject({ usable: true, error: '' });
	});

	it('refuses a non-admin whose admin read is not found', async () => {
		const notFound = () => Response.json({ error: { code: 'not_found', message: 'not found' } }, { status: 404 });
		expect(await signInThenOpen(notFound)).toMatchObject({ usable: false, error: unavailable });
	});
});
