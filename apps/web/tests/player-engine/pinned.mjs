/** A page that loads everything from one web version, whatever share of the traffic that version gets. */
export async function pinnedPage(browser, version) {
	const context = await browser.newContext({
		serviceWorkers: 'block',
		extraHTTPHeaders: { 'Cloudflare-Workers-Version-Overrides': `nntune-web="${version}"`, 'Cache-Control': 'no-cache' }
	});
	const page = await context.newPage();
	return { context, page };
}
