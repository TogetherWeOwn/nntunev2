/**
 * Cloudflare Web Analytics (RUM), gated on the runtime site token: a public
 * 32-character hex site tag. Anything else yields no loader, so pages match a
 * build without RUM, and the shape check keeps the value from adding markup.
 * `static/rum-init.js` starts the beacon; see docs/runbook-observability.md.
 */
export const CLOUDFLARE_BEACON_SRC = 'https://static.cloudflareinsights.com/beacon.min.js';
export const CLOUDFLARE_RUM_ORIGIN = 'https://cloudflareinsights.com';
export const RUM_LOADER_SRC = '/rum-init.js';

const SITE_TOKEN = /^[0-9a-f]{32}$/;

export function webAnalyticsBeacon(token: string | undefined): string {
	const value = token?.trim() ?? '';
	if (!SITE_TOKEN.test(value)) return '';
	return `<script defer src="${RUM_LOADER_SRC}" data-site-token="${value}"></script>`;
}

/** Adds the beacon loader to the first `</head>` in a rendered page chunk. */
export function withWebAnalytics(html: string, beacon: string): string {
	return beacon ? html.replace('</head>', `${beacon}</head>`) : html;
}
