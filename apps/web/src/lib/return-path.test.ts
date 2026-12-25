import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { keepReturnPath, readReturnPath, returnPath, signInHref, takeReturnPath } from './return-path.js';

function stubStorage() {
	const entries = new Map<string, string>();
	vi.stubGlobal('localStorage', {
		getItem: (key: string) => entries.get(key) ?? null,
		setItem: (key: string, value: string) => void entries.set(key, value),
		removeItem: (key: string) => void entries.delete(key)
	});
	return entries;
}

beforeEach(() => void stubStorage());
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

it.each(['/track/0ed0bcfc-ffd4-5be3-8395-03d4708562f7', '/album/a1?track=2', '/search?q=blue%20train&type=album', '/browse/charts/songs?period=day', '/pricing', '/authors'])(
	'brings %s through the sign-in address unchanged',
	(path) => {
		const signIn = new URL(signInHref(new URL(path, 'https://nntune.com')), 'https://nntune.com');
		expect(signIn.pathname).toBe('/login');
		expect(returnPath(signIn.searchParams.get('next'))).toBe(path);
	}
);

it.each([
	null, '', 'track/x', 'https://evil.example/', 'javascript:alert(1)', '//evil.example', '///evil.example', '/\\evil.example',
	'/\t/evil.example', '/\n/evil.example', '/.//evil.example', '/x/..//evil.example', '//nntune.com@evil.example/'
])('never leaves the site for %j', (next) => {
	expect(returnPath(next)).toBeNull();
});

it.each(['/', '/login', '/login?next=%2Flibrary', '/signup', '/auth/magic?token=x', '/api/library', '/v1/library'])(
	'does not return to %s, which is no page a member asks for',
	(next) => expect(returnPath(next)).toBeNull()
);

it('keeps one page for one use', () => {
	expect(keepReturnPath('/track/a')).toBe(true);
	expect(keepReturnPath('/track/b')).toBe(true);
	expect(readReturnPath()).toBe('/track/b');
	expect(takeReturnPath()).toBe('/track/b');
	expect(takeReturnPath()).toBeNull();
});

it('drops an earlier page when the next link is asked for without one', () => {
	keepReturnPath('/playlist/earlier');
	expect(keepReturnPath(null)).toBe(false);
	expect(takeReturnPath()).toBeNull();
});

it('forgets the page after an hour', () => {
	vi.useFakeTimers();
	keepReturnPath('/track/a');
	vi.advanceTimersByTime(59 * 60_000);
	expect(readReturnPath()).toBe('/track/a');
	vi.advanceTimersByTime(60_000);
	expect(takeReturnPath()).toBeNull();
});

it('checks what it reads back, and promises nothing where storage is blocked', () => {
	const entries = stubStorage();
	keepReturnPath('/track/a');
	const [key] = entries.keys();
	for (const kept of ['not json', '[]', '"x"', JSON.stringify({ path: '//evil.example', until: Date.now() + 1000 }), JSON.stringify({ path: '/track/a' })]) {
		entries.set(key!, kept);
		expect(readReturnPath(), kept).toBeNull();
	}
	const denied = () => { throw new DOMException('Denied', 'SecurityError'); };
	vi.stubGlobal('localStorage', { getItem: denied, setItem: denied, removeItem: denied });
	expect(keepReturnPath('/track/a')).toBe(false);
	expect(takeReturnPath()).toBeNull();
});
