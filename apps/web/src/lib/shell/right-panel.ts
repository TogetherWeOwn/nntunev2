import type { Snippet } from 'svelte';

type RightPanelListener = (panel: Snippet | null) => void;

let current: Snippet | null = null;
const listeners = new Set<RightPanelListener>();

export function onRightPanel(listener: RightPanelListener): () => void {
	listeners.add(listener);
	try {
		listener(current);
	} catch {}
	return () => {
		listeners.delete(listener);
	};
}

export function readRightPanel(): Snippet | null {
	return current;
}

export function setRightPanel(panel: Snippet | null): void {
	current = typeof panel === 'function' ? panel : null;
	for (const listener of listeners) {
		try {
			listener(current);
		} catch {}
	}
}
