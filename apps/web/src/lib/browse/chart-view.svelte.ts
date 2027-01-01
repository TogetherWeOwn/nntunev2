import { onDestroy, untrack } from 'svelte';
import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError } from '../api/client.js';
import { observeAccountSession, signInSettled, type AccountSession } from '../auth-fence.js';

export type ChartView<T> = { kind: 'loading' | 'signin' } | { kind: 'ready'; items: T[] } | { kind: 'error'; reference?: string };

export function loadChart<K, T>(key: () => K, read: (client: ApiClient, key: K, signal: AbortSignal) => Promise<T[]>) {
	let view = $state.raw<ChartView<T>>({ kind: 'loading' });
	let session: AccountSession | undefined;
	let attempt = $state(0);
	let abort: AbortController | undefined;
	const account = observeAccountSession(() => { abort?.abort(); attempt++; });
	onDestroy(() => { abort?.abort(); account.dispose(); });

	async function load(current: K) {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		view = { kind: 'loading' };
		try {
			await signInSettled(signal);
			const owner = await account.capture();
			if (signal.aborted) return;
			if (!owner) return void (view = { kind: 'error' });
			const items = await read(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }), current, signal);
			if (signal.aborted) return;
			session = owner;
			view = { kind: 'ready', items };
		} catch (cause) {
			if (signal.aborted) return;
			view = cause instanceof ApiError && cause.status === 401 ? { kind: 'signin' } : { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
		}
	}

	$effect(() => {
		const current = key();
		void attempt;
		untrack(() => void load(current));
	});

	return {
		get view() { return view; },
		retry: () => attempt++,
		/** Another tab can change the account while this chart stays open. The press then plays nothing and loads the chart for the new listener. */
		act(run: (session: AccountSession) => unknown) {
			if (view.kind !== 'ready') return;
			if (session?.isCurrent()) void run(session);
			else attempt++;
		}
	};
}
