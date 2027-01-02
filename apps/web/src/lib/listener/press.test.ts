import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY, AUTH_LOCK } from '../auth-fence.js';

vi.mock('$app/navigation', () => ({ goto: async () => {} }));
vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));

const id = 'cccccccc-0000-4000-8000-000000000001';
const target = { kind: 'album', id, title: 'Album', subtitle: 'Band', artPath: null } as const;

function storage() {
	const entries: Record<string, string> = Object.create(null);
	return Object.assign(entries, {
		getItem: (key: string) => entries[key] ?? null,
		setItem: (key: string, value: string) => void Reflect.set(entries, key, value),
		removeItem: (key: string) => void Reflect.deleteProperty(entries, key)
	});
}

let who: string;
let writes: string[];
let listFails: boolean;
beforeEach(() => {
	vi.resetModules();
	who = 'A';
	writes = [];
	listFails = false;
	vi.stubGlobal('location', { pathname: '/home' });
	vi.stubGlobal('window', Object.assign(new EventTarget(), { localStorage: storage(), sessionStorage: storage() }));
	window.localStorage.setItem(AUTH_GENERATION_KEY, 'original');
	vi.stubGlobal('caches', { keys: async () => [], open: async () => {}, delete: async () => true });
	vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
		const { pathname } = new URL(url);
		const method = init.method ?? 'GET';
		if (method !== 'GET') writes.push(`${who} ${method} ${pathname}`);
		if (pathname === '/v1/me/likes/session') return Response.json({ session_binding: who.repeat(42) + 'A', items: [] });
		if (pathname === '/v1/me/library') return Response.json({ items: [] });
		if (method === 'PUT') return Response.json({ ...target, art_path: null, saved_at: 10, pinned_at: null });
		if (listFails && pathname === '/v1/me/playlists' && method === 'GET') return Response.json({}, { status: 503 });
		if (pathname === '/v1/me/playlists' && method === 'GET') return Response.json({ playlists: [], folders: [] });
		if (method === 'POST') return Response.json({ id, name: 'My playlist', description: '', is_public: false, folder_id: null, track_count: 0, cover_url: null, updated_at: 1 }, { status: 201 });
		return Response.json({}, { status: 404 });
	});
});

afterEach(() => { vi.unstubAllGlobals(); });

async function open() {
	const { listener } = await import('./index.svelte.js');
	const { readToasts } = await import('../shell/toasts.js');
	const { togglePublicSave } = await import('../catalogue/public-save.js');
	const { createPlaylistAndOpen, createFolder } = await import('../library/playlist-menu.js');
	const { playlistDialogs } = await import('../library/playlist-dialogs.svelte.js');
	const { memberPlaylists } = await import('../library/member-playlists.svelte.js');
	const { saved } = await import('../library/saved.svelte.js');
	await listener.acquire();
	await memberPlaylists.load();
	await (await import('../library/scope.js')).confirmSignIn();
	saved.sync();
	await saved.settled();
	return {
		save: () => togglePublicSave({ owner: listener.current, wasSaved: false, target, revalidate: async () => target }),
		playlist: () => createPlaylistAndOpen(undefined, null),
		folder: () => createFolder(null),
		dialog: () => playlistDialogs.request,
		messages: () => readToasts().map(({ message }) => message)
	};
}

const expected = {
	save: () => [`${who} PUT /v1/me/library/album/${id}`],
	playlist: () => [`${who} POST /v1/me/playlists`],
	folder: () => []
};

for (const action of ['save', 'playlist', 'folder'] as const) {
	it.each(['early', 'late', 'missed', 'failed'])(
		`${action} during sign-in belongs to nobody, then the first new press works (%s)`, async (delivery) => {
			const tab = await open(), press = tab[action];
			const event = () => window.dispatchEvent(Object.assign(new Event('storage'), { key: AUTH_GENERATION_KEY }));
			const started = Promise.withResolvers<void>(), finish = Promise.withResolvers<void>();
			const signingIn = navigator.locks.request(AUTH_LOCK, async () => {
				window.localStorage.setItem(AUTH_GENERATION_KEY, 'changing');
				started.resolve();
				await finish.promise;
				who = delivery === 'failed' ? 'A' : 'B';
				window.localStorage.setItem(AUTH_GENERATION_KEY, 'new-' + who);
			});
			await started.promise;
			if (delivery === 'early') event();
			const pending = press();
			await new Promise((resolve) => setTimeout(resolve, 0));
			finish.resolve();
			await signingIn;
			if (delivery === 'late') event();
			await pending;
			expect(tab.dialog()).toBeNull();
			expect(writes).toEqual([]);
			expect(tab.messages()).toContain('We couldn’t do that. Try again.');
			await press();
			if (action === 'folder') expect(tab.dialog()).toMatchObject({ kind: 'folder', initial: 'New folder', owner: { session: { generation: 'new-' + who } } });
			await vi.waitFor(() => expect(writes).toEqual(expected[action]()));
		}
	);

	it(`two simultaneous presses of ${action} without a sign-in act once`, async () => {
		const tab = await open(), press = tab[action];
		await Promise.all([press(), press()]);
		if (action === 'folder') expect(tab.dialog()?.kind).toBe('folder');
		await vi.waitFor(() => expect(writes).toEqual(expected[action]()));
	});
}

it('Create playlist still sends its request when the playlist list cannot be read', async () => {
	listFails = true;
	const { createPlaylistAndOpen } = await import('../library/playlist-menu.js');
	await createPlaylistAndOpen(undefined, null);
	expect(writes).toEqual(['A POST /v1/me/playlists']);
});

it('a press cannot transfer to the listener who signs in while it waits for the browser', async () => {
	const { listener } = await import('./index.svelte.js');
	await listener.acquire();
	const pending = listener.forPress();
	window.localStorage.setItem(AUTH_GENERATION_KEY, 'B');
	expect(await pending).toBeNull();
	const { readToasts } = await import('../shell/toasts.js');
	expect(readToasts().map(({ message }) => message)).toEqual(['We couldn’t do that. Try again.']);
});

it('a press while the lock is held is refused even before storage changes', async () => {
	const { listener } = await import('./index.svelte.js');
	await listener.acquire();
	let press!: ReturnType<typeof listener.forPress>;
	await navigator.locks.request(AUTH_LOCK, () => { press = listener.forPress(); });
	expect(await press).toBeFalsy();
});

it('a dropped press reloads the page only once the sign-in is over', async () => {
	const { listener } = await import('./index.svelte.js');
	await listener.acquire();
	const { promise: finish, resolve } = Promise.withResolvers<void>();
	const signingIn = navigator.locks.request(AUTH_LOCK, () => {
		window.localStorage.setItem(AUTH_GENERATION_KEY, 'B');
		return finish;
	});
	const told: string[] = [];
	listener.onSwitch((reason) => told.push(reason));
	const pending = listener.forPress();
	await new Promise((done) => setTimeout(done, 0));
	expect(told).toEqual([]);
	resolve();
	await signingIn;
	expect(await pending).toBeNull();
	expect(told).toEqual(['stale']);
	expect((await listener.acquire())?.session.generation).toBe('B');
});

it('shared session reads do not cost a listener their press', async () => {
	const { listener } = await import('./index.svelte.js');
	const owner = await listener.acquire();
	await navigator.locks.request(AUTH_LOCK, { mode: 'shared' }, async () => {
		for (let n = 0; n < 100; n++) expect(await listener.forPress()).toBe(owner);
	});
});

it('a read-only invite tree lookup never creates a missing sign-in generation', async () => {
	const { listener } = await import('./index.svelte.js');
	window.localStorage.removeItem(AUTH_GENERATION_KEY);
	expect(await listener.forPress(new AbortController().signal, { readOnly: true })).toBeUndefined();
	expect(window.localStorage.getItem(AUTH_GENERATION_KEY)).toBeNull();
});
