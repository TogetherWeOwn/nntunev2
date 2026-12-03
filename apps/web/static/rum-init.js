/* Cloudflare Web Analytics loader (same-origin script; strict CSP unchanged).
   hooks.server.ts adds it with the site token. It starts the Cloudflare beacon
   unless this document opened from a credential link: a `token` query (magic
   link) or an `invite` fragment parameter (invite link). The browser keeps
   that URL in the navigation timing entry, which the beacon reads, so a page
   cleanup cannot hide it. Such a document never starts the beacon; the next
   document load does.

   The beacon reads the address when it starts and follows single-page
   navigations through the Navigation API. The loader's navigate listener runs
   before the beacon's. It holds back a navigation to a credential URL until the
   beacon has started, then replays it out of the beacon's sight. Browsers
   without the Navigation API offer no such hook, so they get no beacon. */
(function () {
	try {
		var script = document.currentScript;
		var token = script && script.getAttribute('data-site-token');
		if (!token || !/^[0-9a-f]{32}$/.test(token)) return;
		var nav = window.navigation;
		if (!nav || !nav.addEventListener || !nav.navigate) return;
		var carriesCredential = function (href) {
			try {
				var url = new URL(href, location.href);
				// Parsed the way the signup page reads its invite fragment.
				return url.searchParams.has('token') || new URLSearchParams(url.hash.slice(1)).has('invite');
			} catch (e) {
				return true;
			}
		};
		var entry = performance.getEntriesByType && performance.getEntriesByType('navigation')[0];
		if (carriesCredential(location.href) || (entry && carriesCredential(entry.name))) return;
		var started = false;
		var held = null;
		nav.addEventListener('navigate', function (event) {
			if (!event.destination || !carriesCredential(event.destination.url)) return;
			event.stopImmediatePropagation();
			if (started || !event.cancelable) return;
			// The beacon has not started yet: keep the address clean until it has.
			event.preventDefault();
			held = { url: event.destination.url, history: event.navigationType === 'replace' ? 'replace' : 'push' };
		});
		var start = function () {
			started = true;
			if (held) {
				var replay = held;
				held = null;
				nav.navigate(replay.url, { history: replay.history });
			}
		};
		var beacon = document.createElement('script');
		beacon.addEventListener('load', start);
		beacon.addEventListener('error', start);
		beacon.defer = true;
		beacon.src = 'https://static.cloudflareinsights.com/beacon.min.js';
		beacon.setAttribute('data-cf-beacon', JSON.stringify({ token: token, spa: true }));
		document.head.appendChild(beacon);
	} catch (e) {}
})();
