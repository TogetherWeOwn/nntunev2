/**
 * Cloudflare Web Analytics (RUM), gated on the runtime site token.
 *
 * The token is a public 32-character hex site tag. It reaches the browser
 * in the page markup, so it is not a secret. An unset, empty or malformed
 * value yields no loader. Every response then matches a build without RUM.
 * The strict shape check also keeps the value from adding markup.
 *
 * Pages carry the same-origin loader `static/rum-init.js`, which starts the
 * Cloudflare beacon (Web Vitals and single-page navigations) unless the
 * document opened from a credential link. The beacon drops the query string,
 * fragment and URL credentials from the page and referrer locations before
 * sending. Its collector is a separate origin, so the CSP `connect-src` lists
 * it next to the script source.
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
