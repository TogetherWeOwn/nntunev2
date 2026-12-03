/* Cloudflare Web Analytics loader (same-origin script; strict CSP unchanged).
   hooks.server.ts adds it with the site token. It starts the Cloudflare beacon
   unless this document opened from a credential link: a `token` query (magic
   link) or a fragment (invite link). The browser keeps that URL in the
   navigation timing entry, which the beacon reads, so a page cleanup cannot
   hide it. Such a document never starts the beacon; the next document load
   does. */
(function () {
	try {
		var script = document.currentScript;
		var token = script && script.getAttribute('data-site-token');
		if (!token || !/^[0-9a-f]{32}$/.test(token)) return;
		var carriesCredential = function (href) {
			try {
				var url = new URL(href, location.href);
				return url.hash !== '' || url.searchParams.has('token');
			} catch (e) {
				return true;
			}
		};
		var entry = performance.getEntriesByType && performance.getEntriesByType('navigation')[0];
		if (carriesCredential(location.href) || (entry && carriesCredential(entry.name))) return;
		var beacon = document.createElement('script');
		beacon.defer = true;
		beacon.src = 'https://static.cloudflareinsights.com/beacon.min.js';
		beacon.setAttribute('data-cf-beacon', JSON.stringify({ token: token, spa: true }));
		document.head.appendChild(beacon);
	} catch (e) {}
})();
