// Public routes (landing, auth, plans, demos) render the slim public header
// and never mount the app player. The root layout and its load function share
// this one boundary so the player chunk is fetched exactly when it renders.

const PUBLIC_BASES = ['/login', '/signup', '/pricing', '/demo', '/auth'];

export function matchesBoundary(pathname: string, base: string): boolean {
	return pathname === base || pathname.startsWith(`${base}/`);
}

export function isPublicPath(pathname: string): boolean {
	return pathname === '/' || PUBLIC_BASES.some((base) => matchesBoundary(pathname, base));
}
