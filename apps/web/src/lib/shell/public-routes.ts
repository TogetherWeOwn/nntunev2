const PUBLIC_BASES = ['/login', '/signup', '/pricing', '/demo', '/auth', '/s'];

export function matchesBoundary(pathname: string, base: string): boolean {
	return pathname === base || pathname.startsWith(`${base}/`);
}

export function isPublicPath(pathname: string): boolean {
	return pathname === '/' || PUBLIC_BASES.some((base) => matchesBoundary(pathname, base));
}

export const GUEST_ROUTES = [
	'/', '/login', '/signup', '/auth/magic', '/manifest.webmanifest', '/.well-known/security.txt',
	'/api/build', '/api/health', '/api/ready',
	'/s/[kind]/[id]', '/embed/[kind]/[id]'
] as const;

export function isGuestRoute(routeId: string | null): boolean {
	return GUEST_ROUTES.some((route) => route === routeId);
}
