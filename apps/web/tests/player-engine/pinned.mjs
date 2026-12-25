/** A page that loads everything from one web version, whatever share of the traffic that version gets. */
export async function pinnedPage(browser, version) {
	const context = await browser.newContext({
		serviceWorkers: 'block',
		extraHTTPHeaders: { 'Cloudflare-Workers-Version-Overrides': `nntune-web="${version}"`, 'Cache-Control': 'no-cache' }
	});
	const page = await context.newPage();
	// Chromium leaves these headers off the audio worklet request. A page request carries them, so load the worklet from its
	// bytes. The browser accepts any blob that says it is JavaScript, so refuse here what it would refuse from the server.
	await page.addInitScript(() => {
		const { addModule } = AudioWorklet.prototype;
		AudioWorklet.prototype.addModule = async function (url, options) {
			const response = await fetch(url, { mode: 'same-origin', cache: 'no-store', redirect: 'error' });
			if (response.status !== 200 || !/^(text|application)\/javascript\s*(;|$)/i.test(response.headers.get('content-type') ?? '')) {
				throw new Error(`audio worklet: ${response.status} ${response.headers.get('content-type')}`);
			}
			const blob = URL.createObjectURL(await response.blob());
			try {
				await addModule.call(this, blob, options);
			} finally {
				URL.revokeObjectURL(blob);
			}
		};
	});
	return { context, page };
}
