type Listener = (on: boolean) => void;

function createMonoOutput() {
	let on = false;
	const listeners = new Set<Listener>();
	return {
		get: () => on,
		set(next: boolean) {
			if (next === on) return;
			on = next;
			for (const listener of listeners) listener(on);
		},
		subscribe(run: Listener) {
			listeners.add(run);
			return () => void listeners.delete(run);
		}
	};
}

export type MonoSource = Pick<ReturnType<typeof createMonoOutput>, 'get' | 'subscribe'>;
export const monoOutput = createMonoOutput();
