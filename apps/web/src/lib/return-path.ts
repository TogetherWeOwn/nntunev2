const SITE = 'https://nntune.com';
// Not `isGuestRoute`: its list would be added to the code that every page loads.
const NO_MEMBER_PAGE = /^\/($|(login|signup|auth|api|v1)(\/|$))/;
const KEY = 'nntune:return-path';
// Longer than an email link lives, so asking for a second link still ends on the same page.
const KEPT_FOR_MS = 60 * 60 * 1000;

/** The sign-in page, told which page to open afterwards. */
export function signInHref({ pathname, search }: Pick<URL, 'pathname' | 'search'>): string {
	return `/login?next=${encodeURIComponent(pathname + search)}`;
}

/** `next` as a page of this site, or null. Anyone can write a `/login?next=` link, so never go to `next` unchecked. */
export function returnPath(next: string | null): string | null {
	if (!next?.startsWith('/') || !URL.canParse(next, SITE)) return null;
	const { origin, pathname, search } = new URL(next, SITE);
	// `/.//host` is on this site, but the pathname it leaves, `//host`, is not.
	if (origin !== SITE || pathname.startsWith('//') || NO_MEMBER_PAGE.test(pathname)) return null;
	return pathname + search;
}

/** The page that the address of the sign-in page asks for. */
export function askedPath(): string | null {
	return returnPath(new URLSearchParams(window.location.search).get('next'));
}

/** Keeps `path` for an email link opened in another tab of this browser. Says whether it was kept. */
export function keepReturnPath(path: string | null): boolean {
	try {
		localStorage.removeItem(KEY);
		if (path === null) return false;
		localStorage.setItem(KEY, JSON.stringify({ path, until: Date.now() + KEPT_FOR_MS }));
		return true;
	} catch {
		return false;
	}
}

export function readReturnPath(): string | null {
	try {
		const kept = JSON.parse(localStorage.getItem(KEY) ?? 'null') as { path?: unknown; until?: unknown } | null;
		if (typeof kept?.path !== 'string' || typeof kept.until !== 'number' || kept.until <= Date.now()) return null;
		return returnPath(kept.path);
	} catch {
		return null;
	}
}

export function takeReturnPath(): string | null {
	const path = readReturnPath();
	keepReturnPath(null);
	return path;
}
