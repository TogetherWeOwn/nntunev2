const SITE = 'https://nntune.com';
const NO_MEMBER_PAGE = /^\/($|(login|signup|auth|api|v1)(\/|$))/;
const HINT_PREFIX = 'nntune:return-path:';
const MAX_BYTES = 2048;
const encoder = new TextEncoder();
// Matches the 15-minute email-link lifetime so retry hints clear with expired links.
const HINT_TTL_MS = 15 * 60 * 1000;

function hasControl(bytes: Uint8Array): boolean {
	for (const b of bytes) if (b <= 0x1f || b === 0x7f) return true;
	return false;
}

/** The sign-in page, told which page to open afterwards. */
export function signInHref({ pathname, search }: Pick<URL, 'pathname' | 'search'>): string {
	const next = returnPath(pathname + search);
	return next === null ? '/login' : `/login?next=${encodeURIComponent(next)}`;
}

/** `next` as a page of this site, or null. Anyone can write a `/login?next=` link, so never go to `next` unchecked. */
export function returnPath(next: unknown): string | null {
	if (typeof next !== 'string' || !next.startsWith('/') || next.startsWith('//') || next.startsWith('/\\')) return null;
	const rawBytes = encoder.encode(next);
	if (rawBytes.length > MAX_BYTES || hasControl(rawBytes)) return null;
	try {
		const { origin, pathname, search } = new URL(next, SITE);
		// Check the route as the router sees it, but keep the encoded path and query for navigation.
		const route = decodeURIComponent(pathname);
		if (origin !== SITE || route.startsWith('//') || route.startsWith('/\\') ||
			hasControl(encoder.encode(route)) || NO_MEMBER_PAGE.test(route)) return null;
		const out = pathname + search;
		return encoder.encode(out).length <= MAX_BYTES ? out : null;
	} catch {
		return null;
	}
}

/** The page that the address of the sign-in page asks for. */
export function askedPath(): string | null {
	return returnPath(new URLSearchParams(globalThis.window?.location.search).get('next'));
}

// Each tab writes a fresh key so overlapping requests cannot overwrite one another.
// Redemption cannot identify a browser hint and must leave other pending links alone.
function activeHints(storage: Storage): { key: string; path: string | null; until: number }[] {
	const now = Date.now();
	const hints = [];
	// Removing a key can reorder the remaining entries.
	const keys = Array.from({ length: storage.length }, (_, i) => storage.key(i));
	for (const key of keys) {
		if (!key?.startsWith(HINT_PREFIX)) continue;
		const entry = storage.getItem(key);
		let raw: { path?: unknown; until?: unknown } | null;
		try {
			raw = JSON.parse(entry ?? 'null');
		} catch {
			raw = null;
		}
		if (typeof raw?.until !== 'number' || raw.until <= now || raw.until > now + HINT_TTL_MS) {
			storage.removeItem(key);
			continue;
		}
		hints.push({ key, path: returnPath(raw.path), until: raw.until });
	}
	return hints;
}

/** Only for requesting a replacement link. A successful sign-in uses the token's destination. */
export function noteReturnHint(path: string | null): void {
	try {
		const next = returnPath(path);
		// Keep a known conflict ambiguous through the newest request's lifetime.
		const hints = activeHints(localStorage);
		const ambiguous = hints.some((hint) => hint.path !== next);
		try {
			localStorage.setItem(HINT_PREFIX + crypto.randomUUID(), JSON.stringify({
				path: ambiguous ? null : next, until: Date.now() + HINT_TTL_MS
			}));
		} catch {
			// A full store may still allow us to drop a now-misleading destination.
			if (ambiguous) for (const { key } of hints) localStorage.removeItem(key);
		}
	} catch {
		// Storage may be unavailable. The link still carries its own return path.
	}
}

export function readReturnHint(onExpiry?: (until: number) => void): string | null {
	try {
		const hints = activeHints(localStorage);
		const path = hints[0]?.path;
		if (!path || hints.some((hint) => hint.path !== path)) return null;
		onExpiry?.(Math.max(...hints.map((hint) => hint.until)));
		return path;
	} catch {
		return null;
	}
}
