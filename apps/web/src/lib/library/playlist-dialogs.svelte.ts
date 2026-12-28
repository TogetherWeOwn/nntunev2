type Request =
	| { kind: 'edit'; id: string }
	| { kind: 'delete'; id: string; then?: () => void | Promise<void> }
	| { kind: 'folder'; title: string; label: string; initial: string; submit: (name: string) => void }
	| { kind: 'delete-folder'; id: string };

let request = $state.raw<Request | null>(null);

export const playlistDialogs = {
	get request() { return request; },
	edit: (id: string) => { request = { kind: 'edit', id }; },
	/** The playlist stays in the list until `then` has ended. */
	remove: (id: string, then?: () => void | Promise<void>) => { request = { kind: 'delete', id, then }; },
	removeFolder: (id: string) => { request = { kind: 'delete-folder', id }; },
	folder: (options: { title: string; label: string; initial?: string; submit: (name: string) => void }) => {
		request = { kind: 'folder', initial: '', ...options };
	},
	close: () => { request = null; }
};
