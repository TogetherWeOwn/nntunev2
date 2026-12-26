const SITE = 'https://nntune.com';
// Not `isGuestRoute`: its list would be added to the code that every page loads.
const NO_MEMBER_PAGE = /^\/($|(login|signup|auth|api|v1)(\/|$))/;
const KEY = 'nntune:return-path';
const MAX_BYTES = 2048;
const encoder = new TextEncoder();
// Matches the 15-minute email-link lifetime so retry hints clear with expired links.
const HINT_TTL_MS = 15 * 60 * 1000;

function hasControl(bytes: Uint8Array): boolean {
	for (const b of bytes) if (b <= 0x1f || b === 0x7f) return true;
	return false;
}

type StoredHint = { path: string | null; until: number; ambiguous?: boolean };

/** The sign-in page, told which page to open afterwards. */
export function signInHref({ pathname, search }: Pick<URL, 'pathname' | 'search'>): string {
	return `/login?next=${encodeURIComponent(pathname + search)}`;
}

/** `next` as a page of this site, or null. Anyone can write a `/login?next=` link, so never go to `next` unchecked. */
export function returnPath(next: string | null): string | null {
	if (!next?.startsWith('/')) return null;
	const rawBytes = encoder.encode(next);
	if (rawBytes.length > MAX_BYTES || hasControl(rawBytes) || !URL.canParse(next, SITE)) return null;
	const { origin, pathname, search } = new URL(next, SITE);
	// `/.//host` is on this site, but the pathname it leaves, `//host`, is not.
	if (origin !== SITE || pathname.startsWith('//') || NO_MEMBER_PAGE.test(pathname)) return null;
	const out = pathname + search;
	return encoder.encode(out).length <= MAX_BYTES ? out : null;
}

/** The page that the address of the sign-in page asks for. */
export function askedPath(): string | null {
	return returnPath(new URLSearchParams(window.location.search).get('next'));
}

function readRawHint(): StoredHint | null {
	try {
		const raw = JSON.parse(localStorage.getItem(KEY) ?? 'null') as {
			path?: unknown;
			until?: unknown;
			ambiguous?: unknown;
		} | null;
		if (typeof raw?.until !== 'number' || raw.until <= Date.now()) return null;
		if (raw.ambiguous === true) return { path: null, until: raw.until, ambiguous: true };
		if (raw.path === null) return { path: null, until: raw.until };
		if (typeof raw.path !== 'string') return null;
		const path = returnPath(raw.path);
		return path === null ? null : { path, until: raw.until };
	} catch {
		return null;
	}
}

/** Records a retry hint for `/auth/magic`'s "request a new one" link. Never used to choose where a link lands. */
export function noteReturnHint(path: string | null): void {
	const normalized = path === null ? null : returnPath(path);
	try {
		const prev = readRawHint();
		const until = Math.max(prev?.until ?? 0, Date.now() + HINT_TTL_MS);
		const value: StoredHint =
			prev !== null && (prev.ambiguous || prev.path !== normalized)
				? { path: null, until, ambiguous: true }
				: { path: normalized, until };
		localStorage.setItem(KEY, JSON.stringify(value));
	} catch {
		// Storage may be unavailable; the link itself still carries its return path.
	}
}

export function readReturnHint(): string | null {
	const prev = readRawHint();
	if (!prev || prev.ambiguous || prev.path === null) return null;
	return returnPath(prev.path);
}

export function clearReturnHint(): void {
	try {
		localStorage.removeItem(KEY);
	} catch {
		// Ignore blocked storage.
	}
}
