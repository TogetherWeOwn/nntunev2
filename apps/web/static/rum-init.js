/* Cloudflare Web Analytics loader (same-origin script; strict CSP unchanged).
   hooks.server.ts adds it with the site token. It starts the Cloudflare beacon
   unless this document opened from a credential link: a `token` query (magic
   link) or an `invite` fragment parameter (invite link). The browser keeps
   that URL in the navigation timing entry, which the beacon reads, so a page
   cleanup cannot hide it. Such a document never starts the beacon; the next document load
   does. In a document where it runs, the beacon follows single-page
   navigations through the Navigation API, or a pushState wrapper where that
   API is missing. Navigations to a credential URL bypass both, so an invite
   link pasted into an open tab stays out of the beacon. */
(function () {
	try {
		var script = document.currentScript;
		var token = script && script.getAttribute('data-site-token');
		if (!token || !/^[0-9a-f]{32}$/.test(token)) return;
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
		var nav = window.navigation;
		if (nav && nav.addEventListener) {
			// Registered before the beacon's listener, so this runs first.
			nav.addEventListener('navigate', function (event) {
				if (event.destination && carriesCredential(event.destination.url)) event.stopImmediatePropagation();
			});
		}
		var history = window.history;
		var pushState = history.pushState;
		var beacon = document.createElement('script');
		beacon.addEventListener('load', function () {
			var wrapped = history.pushState;
			if (wrapped === pushState) return;
			history.pushState = function (state, title, url) {
				var target = url != null && carriesCredential(String(url)) ? pushState : wrapped;
				return target.apply(history, arguments);
			};
		});
		beacon.defer = true;
		beacon.src = 'https://static.cloudflareinsights.com/beacon.min.js';
		beacon.setAttribute('data-cf-beacon', JSON.stringify({ token: token, spa: true }));
		document.head.appendChild(beacon);
	} catch (e) {}
})();
