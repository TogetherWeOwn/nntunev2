import { defineEnvVars } from '@sveltejs/kit/env';
import { previewSiteOrigin } from './lib/server/preview-origin.js';

type SessionApi = { fetch: typeof fetch };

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
	TEST_SITE_ORIGIN: {
		description:
			"A PR preview site's own https workers.dev origin. Only that origin serves member pages besides nntune.com and staging.nntune.com. Unset, blank or any other value refuses them; never set it in production or staging.",
		schema: previewSiteOrigin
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
