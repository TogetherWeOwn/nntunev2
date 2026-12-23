import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError } from '../api/client.js';
import { AUTH_GENERATION_KEY, type AccountSession } from '../auth-fence.js';
import {
	LIBRARY_SAVED_KEY, parseLegacy, savedEntries, storageOwner, storedLegacy, UNSENT_KEY, UNSENT_TAB_KEY, unsentTabs, type LegacyPlaylist, type SnapshotStorage
} from './cache.js';

/**
 * Playlists that never reached the server, locked. Whoever uses this browser next can hold them but not read them, and they are still here when their own member is back.
 * The name of a parcel has the mark of the sign-in that they are of. The server has the key and gives it again only to the member of that sign-in.
 * If nothing here says whose they are, or the API is one from before that has no keys, the name has a hash of the tab they were in. The key is another hash of
 * that, so only that tab can open it and say so.
 */
type Parcel = readonly [name: string, text: string];
/** `under` is the sign-in that the storage belonged to when a playlist without a name was found in the record of another tab. */
type Unsent = LegacyPlaylist & { under?: string };
/** Playlists to lock, and where they are now: the record of a tab, or a parcel that only a tab can open. `taken` are the entries of the record that go. */
type Found = { from: string; context: string; playlists: Unsent[]; taken?: ReadonlySet<string> };

const bytes = (text: string) => new TextEncoder().encode(text);
const digest = (data: Uint8Array<ArrayBuffer>) => crypto.subtle.digest('SHA-256', data);
/** As the server writes and reads them. `webauthn.ts` has these too, but every page would then list that file as well, and `/login` has no room for its name. */
const toBase64 = (data: ArrayBuffer) => btoa(String.fromCharCode(...new Uint8Array(data))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
const fromBase64 = (text: string) => Uint8Array.from(atob(text.replace(/-/g, '+').replace(/_/g, '/')), (char) => char.charCodeAt(0));
/** What this browser keeps of a sign-in that can have left it. The server knows it by this too, but it names no sign-in of the member who comes after. */
export const signInMark = async (binding: string) => toBase64(await digest(fromBase64(binding)));
const names = (prefix: string) => Object.keys(window.localStorage).filter((name) => name.startsWith(`${prefix}.`));
const client = (owner: AccountSession) => new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
const keyOf = (api: ApiClient, mark: string, nonce?: string) => api.post<{ nonce: string; key: string }>('/v1/me/playlists/import/key', { sign_in: mark, ...(nonce && { nonce }) });

const FIRST = 0x3400, BITS = 15;
/** Puts 15 bits in each character, none of them half of a pair. So a parcel takes about half of the room of what is in it, and a full storage has that where it was. */
function pack(data: Uint8Array): string {
	let text = '', held = 0, bits = 0;
	const push = (byte: number) => {
		held = (held << 8) | byte;
		bits += 8;
		if (bits < BITS) return;
		bits -= BITS;
		text += String.fromCharCode(FIRST + (held >> bits));
		held &= (1 << bits) - 1;
	};
	data.forEach(push);
	// Where the data ends, and then zeros until the last character is full.
	push(1);
	while (bits) push(0);
	return text;
}
function unpack(text: string): Uint8Array<ArrayBuffer> {
	const data: number[] = [];
	let held = 0, bits = 0;
	for (let i = 0; i < text.length; i++) {
		held = (held << BITS) | (text.charCodeAt(i) - FIRST);
		for (bits += BITS; bits >= 8; ) {
			bits -= 8;
			data.push(held >> bits);
			held &= (1 << bits) - 1;
		}
	}
	return Uint8Array.from(data.slice(0, data.lastIndexOf(1)));
}

const cipher = (name: string, iv: Uint8Array<ArrayBuffer>) => ({ name: 'AES-GCM', iv, additionalData: bytes(name) });
async function lock(name: string, key: BufferSource, playlists: readonly Unsent[]): Promise<Parcel> {
	const iv = crypto.getRandomValues(new Uint8Array(12)), text = JSON.stringify(playlists.map(({ id, title, trackIds, signIn, under }) => [id, title, trackIds, signIn, under]));
	const locked = await crypto.subtle.encrypt(cipher(name, iv), await crypto.subtle.importKey('raw', key, 'AES-GCM', false, ['encrypt']), bytes(text));
	return [name, pack(new Uint8Array([...iv, ...new Uint8Array(locked)]))];
}
async function open(name: string, key: BufferSource): Promise<Unsent[]> {
	const data = unpack(window.localStorage.getItem(name)!);
	const text = await crypto.subtle.decrypt(cipher(name, data.slice(0, 12)), await crypto.subtle.importKey('raw', key, 'AES-GCM', false, ['decrypt']), data.slice(12));
	return (JSON.parse(new TextDecoder().decode(text)) as [string, string, string[], string?, string?][])
		.map(([id, title, trackIds, signIn, under]) => ({ id, title, trackIds, ...(signIn && { signIn }), ...(under && { under }) }));
}

/** Undefined on an API from before, which has no keys. */
async function lockForMember(api: ApiClient, signIn: string, playlists: readonly LegacyPlaylist[]): Promise<Parcel | undefined> {
	const mark = await signInMark(signIn);
	try {
		const { nonce, key } = await keyOf(api, mark);
		return await lock(`${UNSENT_KEY}.${mark}.${nonce}`, fromBase64(key), playlists);
	} catch (cause) {
		if (!(cause instanceof ApiError && cause.status === 404)) throw cause;
	}
}
const tabKey = (context: string) => digest(bytes(`${UNSENT_TAB_KEY} key ${context}`));
const tabPrefix = async (context: string) => `${UNSENT_TAB_KEY}.${toBase64(await digest(bytes(`${UNSENT_TAB_KEY} name ${context}`)))}`;
const lockForTab = async (context: string, playlists: readonly Unsent[]) => lock(`${await tabPrefix(context)}.${crypto.randomUUID()}`, await tabKey(context), playlists);

const lockFor = async (api: ApiClient, signIn: string | undefined, context: string, playlists: readonly Unsent[]) =>
	(signIn && await lockForMember(api, signIn, playlists)) || lockForTab(context, playlists);

/** Puts parcels in the place of `from`, with the first of `rests` that there is room for. `from` goes last, unless a full storage has no room for both. */
function put(parcels: readonly Parcel[], from: string, rests: readonly unknown[][]) {
	const local = window.localStorage, before = local.getItem(from);
	let failed: unknown;
	for (const full of [false, true]) for (const rest of rests) {
		try {
			if (full) local.removeItem(from);
			for (const parcel of parcels) local.setItem(...parcel);
			if (rest.length) local.setItem(from, JSON.stringify(rest));
			else local.removeItem(from);
			return;
		} catch (cause) {
			failed = cause;
			for (const [name] of parcels) local.removeItem(name);
		}
	}
	if (before !== null) local.setItem(from, before);
	throw failed;
}

/**
 * What is not of `binding`, or waits, or does not say whose it is. What this sign-in has in its own tab stays until it is sent, because the version before reads it there.
 * Every playlist has its name or is locked before the storage gets an owner. One without a name was put there since by a page of the version before, which can have
 * done that with the cookie of someone else. So it is of this tab only while the storage is, and else it goes: it is a copy of a locked one, or of one that the server has.
 */
function readable(session: SnapshotStorage, binding: string): Found[] {
	const tabs = new Map(unsentTabs(session)), [generation, under] = storageOwner(), replaced = !!generation && generation !== window.localStorage.getItem(AUTH_GENERATION_KEY);
	return names(LIBRARY_SAVED_KEY).flatMap((from) => {
		const context = from.slice(LIBRARY_SAVED_KEY.length + 1), tab = tabs.get(context), playlists: Unsent[] = [], taken = new Set<string>();
		for (const entry of savedEntries(from)) {
			const playlist = parseLegacy(entry), copy = !playlist?.signIn && (replaced || (!!under && !!tab && tab !== under)), signIn = playlist?.signIn ?? tab;
			if (!playlist || (!copy && signIn === binding && (entry as { kind: string }).kind === 'playlist')) continue;
			taken.add(JSON.stringify(entry));
			if (!playlist.locked && !copy) playlists.push({ ...playlist, ...(signIn ? { signIn } : { under }) });
		}
		return taken.size ? [{ from, context, playlists, taken }] : [];
	});
}
const parcelsOfTabs = async (session: SnapshotStorage) => (await Promise.all(unsentTabs(session).map(async ([context, signIn]) =>
	names(await tabPrefix(context)).map((from) => ({ from, context, signIn }))))).flat();

export const hasOthers = async (session: SnapshotStorage, binding: string) => readable(session, binding).length > 0 || (await parcelsOfTabs(session)).length > 0;

/**
 * Locks what `readable` finds, for their member what only this tab could open, and a copy of what this sign-in has here without its name.
 * Throws if something is left, and then the storage must not go to `binding`.
 */
export async function lockAll(session: SnapshotStorage, owner: AccountSession, binding: string): Promise<void> {
	const api = client(owner), found = readable(session, binding);
	for (const { from, context, signIn } of await parcelsOfTabs(session)) {
		const playlists = await open(from, await tabKey(context)).catch(() => {});
		if (playlists) found.push({ from, context, playlists: playlists.filter(({ under }) => !under || under === signIn).map(({ under, ...playlist }) => ({ signIn, ...playlist })) });
	}
	for (const { from, context, playlists, taken } of found) {
		const parcels: Parcel[] = [];
		for (const signIn of new Set(playlists.map(({ signIn }) => signIn))) {
			const theirs = playlists.filter((playlist) => playlist.signIn === signIn);
			parcels.push(await lockFor(api, signIn, context, theirs));
		}
		await commit(owner, () => put(parcels, from, [taken ? savedEntries(from).filter((entry) => !taken.has(JSON.stringify(entry))) : []]));
	}
	const left = new Set((await parcelsOfTabs(session)).map(({ context }) => context)), [own] = unsentTabs(session), from = own?.[1] === binding && `${LIBRARY_SAVED_KEY}.${own[0]}`;
	const unnamed = from ? savedEntries(from).flatMap((entry) => parseLegacy(entry) ?? []).filter(({ signIn }) => !signIn) : [];
	if (from && unnamed.length) await lockOwn(owner, from, binding, unnamed);
	const tabs = unsentTabs(session).filter(([context]) => left.has(context));
	if (tabs.length) session.setItem(UNSENT_TAB_KEY, JSON.stringify(tabs));
	else session.removeItem(UNSENT_TAB_KEY);
}

async function commit(owner: AccountSession, work: () => void) {
	if (!await owner.run(() => { work(); return true; })) throw new Error('No account session');
}

/**
 * Locks this sign-in's own playlists before they are sent, because the answer can come after its time here. They stay readable in the record `from` for the version
 * before, unless there is no room for both.
 */
export async function lockOwn(owner: AccountSession, from: string, signIn: string, playlists: readonly LegacyPlaylist[]): Promise<void> {
	const ids = new Set(playlists.map(({ id }) => id));
	const parcel = await lockFor(client(owner), signIn, from.slice(LIBRARY_SAVED_KEY.length + 1), playlists.map((playlist) => ({ ...playlist, signIn })));
	await commit(owner, () => {
		const entries = savedEntries(from).map((entry) => {
			const playlist = parseLegacy(entry);
			return playlist && ids.has(playlist.id) ? { own: storedLegacy({ ...playlist, signIn, locked: true }, 'playlist') } : { entry };
		});
		put([parcel], from, [entries.map(({ own, entry }) => own ?? entry), entries.flatMap(({ own, entry }) => own ? [] : [entry])]);
	});
}

/** A parcel that is open. */
export type Opened = { name: string; key: BufferSource; playlists: LegacyPlaylist[] };

/** What is locked for the member who is signed in. */
export async function openOwn(owner: AccountSession): Promise<Opened[]> {
	const api = client(owner), opened: Opened[] = [];
	for (const name of names(UNSENT_KEY).filter((name) => !name.startsWith(`${UNSENT_TAB_KEY}.`))) {
		const [mark, ...nonce] = name.slice(UNSENT_KEY.length + 1).split('.');
		try {
			const key = fromBase64((await keyOf(api, mark!, nonce.join('.'))).key);
			opened.push({ name, key, playlists: await open(name, key) });
		} catch (cause) {
			// It is of someone else, or the API has no such key.
			if (cause instanceof ApiError && ![403, 404, 422].includes(cause.status)) throw cause;
		}
	}
	return opened;
}

/** The server has these now. */
export async function forget(signIn: string, ids: readonly string[], opened: readonly Opened[]) {
	const local = window.localStorage;
	for (const parcel of opened) {
		const rest = parcel.playlists.filter(({ id }) => !ids.includes(id));
		if (rest.length === parcel.playlists.length) continue;
		const next = rest.length ? await lock(parcel.name, parcel.key, rest) : undefined;
		parcel.playlists = rest;
		// Another tab can have sent the others by now.
		if (next && local.getItem(parcel.name) !== null) local.setItem(...next);
		else local.removeItem(parcel.name);
	}
	for (const key of names(LIBRARY_SAVED_KEY)) {
		const entries = savedEntries(key), rest = entries.filter((entry) => {
			const playlist = parseLegacy(entry);
			return !(playlist?.signIn === signIn && ids.includes(playlist.id));
		});
		if (rest.length < entries.length) put([], key, [rest]);
	}
}
