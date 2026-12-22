import { subscribeLocalAuthTransition } from '../auth-transition.js';
import { LIBRARY_AUTH_TRANSITION_KEY } from '../library/cache.js';
import { observeListenEvents, type ListenEvent, type ListenObserver } from './observeListenEvents.js';

interface PlayerListenScope {
	send(event: ListenEvent): void;
	close(): Promise<void>;
	dispose(): void;
}

export function createPlayerListenHistory(scope: PlayerListenScope, lifecycle: Window = window) {
	const observers = new Map<HTMLAudioElement, ListenObserver>();
	const startedPlaybacks = new Set<string>();
	const listeners = new AbortController();
	const { signal } = listeners;
	let phase: 'observing' | 'draining' | 'closed' = 'observing';
	let hidden = false;

	function clear() {
		for (const observer of observers.values()) observer.dispose();
		observers.clear();
	}
	function stopListening() {
		phase = 'closed';
		startedPlaybacks.clear();
		unsubscribe();
		listeners.abort();
	}
	function resetAtAuthBoundary() {
		if (phase === 'closed') return;
		stopListening();
		try { scope.dispose(); } finally { clear(); }
	}
	const unsubscribe = subscribeLocalAuthTransition(resetAtAuthBoundary);

	async function drain() {
		try { await scope.close(); } catch {}
		finally { stopListening(); }
	}
	function dispose() {
		if (phase !== 'observing') return;
		phase = 'draining';
		clear();
		if (!signal.aborted) void drain();
	}
	lifecycle.addEventListener('storage', ({ key }) => {
		if (key === LIBRARY_AUTH_TRANSITION_KEY) resetAtAuthBoundary();
	}, { signal });
	lifecycle.addEventListener('pagehide', ({ persisted }) => {
		hidden = true;
		if (persisted) for (const observer of observers.values()) observer.finish();
		else dispose();
	}, { signal });
	lifecycle.addEventListener('pageshow', ({ persisted }) => {
		if (persisted) hidden = false;
	}, { signal });

	return {
		dispose,
		resetAtAuthBoundary,
		finish: (audio: HTMLAudioElement) => observers.get(audio)?.finish(),
		attach(audio: HTMLAudioElement, trackId?: string, grantPlayId?: () => string | undefined) {
			if (phase !== 'observing' || !trackId || !grantPlayId || observers.has(audio)) return () => {};
			const observer = observeListenEvents(audio, {
				trackId,
				grantPlayId,
				startedPlaybacks,
				canStart: () => phase === 'observing' && !hidden,
				sender: { send: (event) => { if (phase !== 'closed') scope.send(event); } }
			});
			observers.set(audio, observer);
			return () => {
				if (observers.get(audio) === observer) observers.delete(audio);
				observer.dispose();
			};
		}
	};
}
