import { untrack } from 'svelte';
import { listener, type ListenerOwner } from '../listener/index.svelte.js';

type Request =
	| { kind: 'edit'; id: string; owner: ListenerOwner }
	| { kind: 'delete'; id: string; owner: ListenerOwner; then?: () => void | Promise<void> }
	| { kind: 'folder'; title: string; label: string; initial: string; owner: ListenerOwner; submit: (name: string, owner: ListenerOwner) => void }
	| { kind: 'delete-folder'; id: string; owner: ListenerOwner };

let request = $state.raw<Request | null>(null);
let watched = false;

function ensureWatched() {
	if (watched) return;
	watched = true;
	listener.onSwitch((reason, told) => {
		if (reason !== 'expired' && !told?.isCurrent()) request = null;
	});
}

function resolveOwner(owner?: ListenerOwner | null): ListenerOwner | undefined {
	ensureWatched();
	const scope = owner ?? untrack(() => listener.current);
	if (!scope || !scope.ensureCurrent()) return undefined;
	return scope;
}

export const playlistDialogs = {
	get request() {
		ensureWatched();
		return request;
	},
	edit: (id: string, owner?: ListenerOwner | null) => {
		const scope = resolveOwner(owner);
		if (scope) request = { kind: 'edit', id, owner: scope };
	},
	remove: (id: string, then?: () => void | Promise<void>, owner?: ListenerOwner | null) => {
		const scope = resolveOwner(owner);
		if (scope) request = { kind: 'delete', id, owner: scope, then };
	},
	removeFolder: (id: string, owner?: ListenerOwner | null) => {
		const scope = resolveOwner(owner);
		if (scope) request = { kind: 'delete-folder', id, owner: scope };
	},
	folder: (options: { title: string; label: string; initial?: string; owner?: ListenerOwner | null; submit: (name: string, owner: ListenerOwner) => void }) => {
		const scope = resolveOwner(options.owner);
		if (scope) request = { kind: 'folder', initial: options.initial ?? '', title: options.title, label: options.label, owner: scope, submit: options.submit };
	},
	close: () => { request = null; }
};
