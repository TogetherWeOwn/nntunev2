import { useListenerLoad, type ListenerOwner } from '../listener/index.svelte.js';

export type ChartView<T> = { kind: 'loading' | 'signin' } | { kind: 'ready'; items: T[] } | { kind: 'error'; reference?: string };

export function loadChart<K, T>(key: () => K, read: (owner: ListenerOwner, key: K, signal: AbortSignal) => Promise<T[]>) {
	const loaded = useListenerLoad(key, read);
	const view = $derived.by<ChartView<T>>(() => {
		const current = loaded.view;
		if (current.kind === 'ready') return { kind: 'ready', items: current.data };
		if (current.kind === 'loading' || current.kind === 'signin') return current;
		return { kind: 'error', reference: current.kind === 'error' ? current.reference : undefined };
	});

	return {
		get view() { return view; },
		retry: loaded.retry
	};
}
