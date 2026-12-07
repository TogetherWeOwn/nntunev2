import { describe, expect, it } from 'vitest';
import { isGuestRoute, isPublicPath } from './public-routes.js';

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
});

describe('guest route allow-list', () => {
	it('is exact and leaves pricing, the demo and unknown routes to members', () => {
		for (const id of ['/', '/login', '/auth/magic', '/api/health']) expect(isGuestRoute(id), id).toBe(true);
		for (const id of ['/pricing', '/demo/player', '/login/x', '/admin', null]) expect(isGuestRoute(id), String(id)).toBe(false);
	});
});
