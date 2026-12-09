import type { ShareTarget } from './target.js';

export type ShareOptions = { currentSeconds?: number };

let current = $state<({ target: ShareTarget } & ShareOptions) | null>(null);

export const shareDialogStore = {
	get current() {
		return current;
	},
	open(target: ShareTarget, options: ShareOptions = {}) {
		current = { target, ...options };
	},
	close() {
		current = null;
	}
};

export const openShare = shareDialogStore.open;
