import { describe, expect, it } from 'vitest';
import { isPublicPath, matchesBoundary } from './public-routes.js';

describe('public route boundary', () => {
	it('treats the landing, auth, plans and demo trees as public', () => {
		for (const path of ['/', '/login', '/signup', '/pricing', '/demo/player', '/auth/magic']) {
			expect(isPublicPath(path), path).toBe(true);
		}
	});

	it('keeps app routes and boundary look-alikes out of the public shell', () => {
		for (const path of ['/home', '/library', '/now-playing', '/account/billing', '/loginx', '/demos', '/authz']) {
			expect(isPublicPath(path), path).toBe(false);
		}
	});

	it('matches a base exactly or as a path prefix', () => {
		expect(matchesBoundary('/library', '/library')).toBe(true);
		expect(matchesBoundary('/library/liked', '/library')).toBe(true);
		expect(matchesBoundary('/library2', '/library')).toBe(false);
	});
});
