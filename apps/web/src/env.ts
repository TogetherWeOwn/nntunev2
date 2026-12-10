import { defineEnvVars } from '@sveltejs/kit/env';

type SessionApi = { fetch: typeof fetch };

/**
 * Public runtime environment for the web frontend. Declared here (SvelteKit 3
 * `defineEnvVars`) so `$app/env/public` is typed; consumed by the app
 * through {@link ApiClient}.
 *
 * `PUBLIC_API_BASE_URL` is empty by default, which makes the client use
 * same-origin relative URLs (e.g. `/v1/auth/magic/start`). Set it to the
 * `workers/api` URL when the API deploys separately (wrangler `[vars]` or
 * platform env). A non-empty value must also be present in the **build**
 * environment: the Content-Security-Policy's `connect-src`/`media-src` are
 * derived from it at build time (`cspSources` in `src/lib/security/headers.ts`,
 * wired in `vite.config.ts`), so a runtime-only override would have the
 * browser block the cross-origin calls this value enables. ApiClient includes credentials so the HttpOnly session cookie
 * is sent. For a different origin, the API must allow the exact frontend origin
 * with credentialed CORS (never `*`); because the cookie is SameSite=Lax, the
 * frontend and API must also be same-site over HTTPS. Only variables marked
 * public ship to the browser.
 */
export const variables = defineEnvVars({
	PUBLIC_BROWSER_PLAYBACK: {
		public: true,
		description: 'Use the same-origin browser playback relay when set to 1.',
		schema: (value) => value === '1'
	},
	PUBLIC_API_BASE_URL: {
		public: true,
		description: 'Base URL of the workers/api worker. Empty means same-origin.',
		schema: (value) => value ?? ''
	},
	CF_WEB_ANALYTICS_TOKEN: {
		description:
			'Cloudflare Web Analytics site token. Unset or empty serves no RUM beacon (src/lib/observability/web-analytics.ts).',
		schema: (value) => value ?? ''
	},
	PROTECTED_PLAYER: {
		description:
			"The API's protected player switch: off, admin or on. Unset is off. Anything but off adds 'wasm-unsafe-eval' to script-src (src/lib/security/headers.ts).",
		schema: (value) => (value === 'admin' || value === 'on' ? value : 'off')
	},
	SESSION_API: {
		description:
			'Cloudflare service binding for member session verification. Absent in local previews.',
		schema: (value: unknown): SessionApi | undefined =>
			value !== null &&
			typeof value === 'object' &&
			'fetch' in value &&
			typeof value.fetch === 'function'
				? (value as SessionApi)
				: undefined
	}
});
