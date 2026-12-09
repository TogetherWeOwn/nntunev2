// Public routes (landing, auth, plans, demos) render the slim public header
// and never mount the app player. The root layout and its load function share
// this one boundary so the player chunk is fetched exactly when it renders.

const PUBLIC_BASES = ['/login', '/signup', '/pricing', '/demo', '/auth', '/s', '/embed'];

export function matchesBoundary(pathname: string, base: string): boolean {
	return pathname === base || pathname.startsWith(`${base}/`);
}

export function isPublicPath(pathname: string): boolean {
	return pathname === '/' || PUBLIC_BASES.some((base) => matchesBoundary(pathname, base));
}

// The only routes a signed-out visitor can load, by SvelteKit route id. Every
// other route is member-only until listed here. Unlike isPublicPath, which only
// picks the slim shell chrome, this list gates access. The /api entries stay
// open for deploy smoke and release checks.
export const GUEST_ROUTES = [
	'/', '/login', '/signup', '/auth/magic', '/manifest.webmanifest', '/.well-known/security.txt',
	'/api/build', '/api/health', '/api/ready',
	'/s/[kind]/[id]', '/embed/[kind]/[id]'
] as const;

export function isGuestRoute(routeId: string | null): boolean {
	return GUEST_ROUTES.some((route) => route === routeId);
}
