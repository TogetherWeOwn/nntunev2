import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { noteReturnHint, readReturnHint, returnPath, signInHref } from './return-path.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: '' }));

function stubStorage() {
	const entries = new Map<string, string>();
	vi.stubGlobal('localStorage', {
		get length() { return entries.size; },
		key: (index: number) => [...entries.keys()][index] ?? null,
		getItem: (key: string) => entries.get(key) ?? null,
		setItem: (key: string, value: string) => void entries.set(key, value),
		removeItem: (key: string) => void entries.delete(key)
	});
	return entries;
}

beforeEach(() => void stubStorage());
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

it.each(['/track/0ed0bcfc-ffd4-5be3-8395-03d4708562f7', '/album/a1?track=2', '/search?q=blue%20train&type=album', '/browse/charts/songs?period=day', '/pricing', '/authors', '/%6cibrary'])(
	'brings %s through the sign-in address unchanged',
	(path) => {
		const signIn = new URL(signInHref(new URL(path, 'https://nntune.com')), 'https://nntune.com');
		expect(signIn.pathname).toBe('/login');
		expect(returnPath(signIn.searchParams.get('next'))).toBe(path);
	}
);

it.each([
	null, '', 'track/x', 'https://evil.example/', 'javascript:alert(1)', '//evil.example', '///evil.example', '/\\evil.example',
	'/\t/evil.example', '/\n/evil.example', '/.//evil.example', '/x/..//evil.example', '//nntune.com@evil.example/',
	'//nntune.com/track/a', '/%2Fevil.example', '/%5cevil.example', '/track/%00', '/track/%zz'
])('never leaves the site for %j', (next) => {
	expect(returnPath(next)).toBeNull();
});

it.each(['/', '/login', '/login?next=%2Flibrary', '/signup', '/auth/magic?token=x', '/api/library', '/v1/library', '/%6cogin', '/%61uth/magic', '/api%2Flibrary'])(
	'does not return to %s, which is no page a member asks for',
	(next) => expect(returnPath(next)).toBeNull()
);

it('preserves long multibyte searches and enforces the shared 2048-byte limit and control-byte rejection', () => {
	const cjk60 = `/search?${new URLSearchParams({ q: '音'.repeat(60) })}`;
	const cjk100 = `/search?${new URLSearchParams({ q: '音'.repeat(100), type: 'albums' })}`;
	const exactLimit = `/search?q=${'a'.repeat(2038)}`;
	const overLimit = `/search?q=${'a'.repeat(2039)}`;
	const encodedOverLimit = `/search?q=${'音'.repeat(300)}`;
	for (const path of [cjk60, cjk100, exactLimit]) {
		const signIn = new URL(signInHref(new URL(path, 'https://nntune.com')), 'https://nntune.com');
		expect(returnPath(signIn.searchParams.get('next'))).toBe(path);
	}
	for (const rejected of [overLimit, encodedOverLimit, '/track/a\x001', '/track/a\t1', '/track/a\n1', '/track/a\x7f1']) {
		expect(returnPath(rejected), rejected).toBeNull();
	}
});

it('keeps a single retry hint and refreshes when the same page is requested again', () => {
	vi.useFakeTimers();
	noteReturnHint('/track/a');
	vi.advanceTimersByTime(10 * 60_000);
	noteReturnHint('/track/a');
	vi.advanceTimersByTime(10 * 60_000);
	expect(readReturnHint()).toBe('/track/a');
	vi.advanceTimersByTime(5 * 60_000);
	expect(readReturnHint()).toBeNull();
});

it('clears the retry hint once two different pages are requested within 15 minutes', () => {
	vi.useFakeTimers();
	noteReturnHint('/track/a');
	vi.advanceTimersByTime(10 * 60_000);
	noteReturnHint('/browse/charts/songs?period=day');
	expect(readReturnHint()).toBeNull();
	vi.advanceTimersByTime(5 * 60_000);
	expect(readReturnHint()).toBeNull();
	// A third request within the same window stays ambiguous.
	noteReturnHint('/track/c');
	expect(readReturnHint()).toBeNull();
	// After the window expires, a fresh single request works again.
	vi.advanceTimersByTime(15 * 60_000);
	noteReturnHint('/track/d');
	expect(readReturnHint()).toBe('/track/d');
});

it('withholds the retry destination when another tab saves a different request during the write', () => {
	const write = localStorage.setItem;
	let interleaved = false;
	localStorage.setItem = (key, value) => {
		if (!interleaved) {
			interleaved = true;
			noteReturnHint('/album/b');
		}
		write(key, value);
	};
	noteReturnHint('/track/a');
	expect(interleaved).toBe(true);
	expect(readReturnHint()).toBeNull();
});

it('marks the retry hint ambiguous when a bare sign-in follows a page sign-in', () => {
	noteReturnHint('/playlist/earlier');
	noteReturnHint(null);
	expect(readReturnHint()).toBeNull();
	noteReturnHint('/playlist/later');
	expect(readReturnHint()).toBeNull();
});

it('expires the retry hint after 15 minutes and removes only its own storage', () => {
	const entries = stubStorage();
	entries.set('unrelated', 'kept');
	vi.useFakeTimers();
	noteReturnHint('/track/a');
	vi.advanceTimersByTime(14 * 60_000);
	expect(readReturnHint()).toBe('/track/a');
	vi.advanceTimersByTime(60_000);
	expect(readReturnHint()).toBeNull();
	expect([...entries]).toEqual([['unrelated', 'kept']]);
});

it('checks what it reads back, and ignores blocked storage', () => {
	const entries = stubStorage();
	noteReturnHint('/track/a');
	const [key] = entries.keys();
	for (const kept of ['not json', '[]', '"x"', JSON.stringify({ path: '//evil.example', until: Date.now() + 1000 }), JSON.stringify({ path: '/track/a' })]) {
		entries.set(key!, kept);
		expect(readReturnHint(), kept).toBeNull();
	}
	const denied = () => { throw new DOMException('Denied', 'SecurityError'); };
	vi.stubGlobal('localStorage', { get length() { return denied(); } });
	expect(() => noteReturnHint('/track/a')).not.toThrow();
	expect(readReturnHint()).toBeNull();

	// Reading can succeed even when a write or expiry cleanup is blocked.
	const stale = stubStorage();
	noteReturnHint('/track/a');
	const [staleKey] = stale.keys();
	localStorage.setItem = denied;
	expect(() => noteReturnHint('/track/b')).not.toThrow();
	expect(readReturnHint()).toBeNull();
	stale.set(staleKey!, JSON.stringify({ path: '/track/a', until: 0 }));
	localStorage.removeItem = denied;
	expect(readReturnHint()).toBeNull();
});

it('does not confuse an invalid finish result with a destination', () => {
	for (const value of [undefined, 1, {}, ['/track/a']]) expect(returnPath(value)).toBeNull();
});

it('keeps the original request when email replies arrive in reverse order', async () => {
	const { emailSignInLink } = await import('./email-login.js');
	const location = { search: '?next=%2Ftrack%2Fa' };
	vi.stubGlobal('window', { location });
	const first = Promise.withResolvers<Response>();
	const fetchFn = vi.fn<typeof fetch>()
		.mockReturnValueOnce(first.promise)
		.mockResolvedValueOnce(Response.json({ ok: true }));
	vi.stubGlobal('fetch', fetchFn);
	const pending = emailSignInLink('ada@example.com', new AbortController().signal);
	location.search = '?next=%2Falbum%2Fb';
	expect(await emailSignInLink('bob@example.com', new AbortController().signal)).toBe(true);
	first.resolve(Response.json({ ok: true }));
	expect(await pending).toBe(true);
	expect(fetchFn.mock.calls.map(([, init]) => JSON.parse(String(init?.body)))).toEqual([
		{ email: 'ada@example.com', return_path: '/track/a' },
		{ email: 'bob@example.com', return_path: '/album/b' }
	]);
	expect(readReturnHint()).toBeNull();
});

it('does not change a retry after a failed request, and can send with storage blocked', async () => {
	const { emailSignInLink } = await import('./email-login.js');
	noteReturnHint('/album/b');
	vi.stubGlobal('window', { location: { search: '?next=%2Ftrack%2Fa' } });
	const fetchFn = vi.fn<typeof fetch>()
		.mockResolvedValueOnce(Response.json({}, { status: 500 }))
		.mockResolvedValueOnce(Response.json({ ok: true }));
	vi.stubGlobal('fetch', fetchFn);
	await expect(emailSignInLink('ada@example.com', new AbortController().signal)).rejects.toMatchObject({ status: 500 });
	expect(readReturnHint()).toBe('/album/b');
	vi.stubGlobal('localStorage', undefined);
	expect(await emailSignInLink('ada@example.com', new AbortController().signal)).toBe(true);
	expect(JSON.parse(String(fetchFn.mock.calls[1]![1]?.body))).toEqual({ email: 'ada@example.com', return_path: '/track/a' });
});
