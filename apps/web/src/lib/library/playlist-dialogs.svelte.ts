type Request =
	| { kind: 'edit'; id: string }
	| { kind: 'delete'; id: string; then?: () => void }
	| { kind: 'folder'; title: string; label: string; initial: string; submit: (name: string) => void }
	| { kind: 'delete-folder'; id: string };

let request = $state.raw<Request | null>(null);

/** Every playlist dialog opens from here; `PlaylistDialogs` is mounted once in the member shell. */
export const playlistDialogs = {
	get request() { return request; },
	edit: (id: string) => { request = { kind: 'edit', id }; },
	/** Asks before deleting; `then` runs once the member confirms, e.g. to leave the deleted playlist's page. */
	remove: (id: string, then?: () => void) => { request = { kind: 'delete', id, then }; },
	removeFolder: (id: string) => { request = { kind: 'delete-folder', id }; },
	/** Asks for a folder name, for a new folder or a rename. */
	folder: (options: { title: string; label: string; initial?: string; submit: (name: string) => void }) => {
		request = { kind: 'folder', initial: '', ...options };
	},
	close: () => { request = null; }
};
