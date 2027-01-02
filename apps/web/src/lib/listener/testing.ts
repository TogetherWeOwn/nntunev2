import { ApiClient, type FetchFn } from '../api/client.js';
import type { AccountSession } from '../auth-fence.js';
import { createListenerOwner, type ManagedListenerOwner } from './ownership.js';

export interface TestListenerOptions {
	generation?: string;
	session?: AccountSession;
	baseUrl?: string;
	fetchFn?: FetchFn;
	api?: ApiClient;
	get?: (path: string, headers?: Record<string, string>, signal?: AbortSignal) => Promise<unknown>;
	onStale?: () => void;
}

export function createTestListener(options: TestListenerOptions = {}): {
	owner: ManagedListenerOwner;
	session: AccountSession;
	leave: () => void;
} {
	const lifetime = new AbortController();
	const session: AccountSession = options.session ?? {
		generation: options.generation ?? 'synthetic',
		signal: lifetime.signal,
		isCurrent: () => !lifetime.signal.aborted,
		run: async <T,>(work: () => T) => (lifetime.signal.aborted ? undefined : work())
	};
	const api = options.api ?? (options.get
		? ({ get: options.get } as unknown as ApiClient)
		: new ApiClient({
			baseUrl: options.baseUrl ?? 'https://api.example.test',
			fetchFn: options.fetchFn,
			session: { owner: session }
		}));
	const owner = createListenerOwner(session, {
		api,
		boundApi: (binding?: string, baseUrl = options.baseUrl ?? 'https://api.example.test') =>
			new ApiClient({ baseUrl, fetchFn: options.fetchFn, session: { owner: session, ...(binding && { binding }) } }),
		onStale: () => options.onStale?.()
	});
	return {
		owner,
		session,
		leave: () => {
			lifetime.abort();
			owner._dispose();
		}
	};
}
