const SHA40 = /^[0-9a-f]{40}$/;

export function parseBuildSha(value: unknown): string {
	return typeof value === 'string' && SHA40.test(value) ? value : 'unknown';
}

export function isBuildShaKnown(sha?: string): boolean {
	return typeof sha === 'string' && SHA40.test(sha);
}

declare const __BUILD_SHA__: string | undefined;

const baked: unknown =
	typeof __BUILD_SHA__ !== 'undefined' ? __BUILD_SHA__ : 'unknown';

export const BUILD_SHA: string = parseBuildSha(baked);
