/**
 * Cloudflare Web Analytics (RUM) beacon, gated on the runtime site token.
 *
 * The token is a public 32-character hex site tag. It reaches the browser
 * in the page markup, so it is not a secret. An unset, empty or malformed
 * value yields no beacon. Every response then matches a build without RUM.
 * The strict shape check also keeps the value from adding markup.
 *
 * The beacon reports Web Vitals and single-page navigations (`spa`). It
 * drops the query string, fragment and URL credentials from the page and
 * referrer locations before sending. Its collector is a separate origin, so
 * the CSP `connect-src` lists it next to the script source.
 */
export const CLOUDFLARE_BEACON_SRC = 'https://static.cloudflareinsights.com/beacon.min.js';
export const CLOUDFLARE_RUM_ORIGIN = 'https://cloudflareinsights.com';

const SITE_TOKEN = /^[0-9a-f]{32}$/;

export function webAnalyticsBeacon(token: string | undefined): string {
	const value = token?.trim() ?? '';
	if (!SITE_TOKEN.test(value)) return '';
	const config = JSON.stringify({ token: value, spa: true });
	return `<script defer fetchpriority="low" src="${CLOUDFLARE_BEACON_SRC}" data-cf-beacon='${config}'></script>`;
}

/** Adds the beacon to the first `</head>` in a rendered page chunk. */
export function withWebAnalytics(html: string, beacon: string): string {
	return beacon ? html.replace('</head>', `${beacon}</head>`) : html;
}
