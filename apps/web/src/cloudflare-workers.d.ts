declare module 'cloudflare:workers' {
	export const env: { SESSION_API?: { fetch: typeof fetch } };
}
