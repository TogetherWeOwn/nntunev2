/* Cloudflare Web Analytics loader (same-origin script; strict CSP unchanged).
   The Cloudflare beacon removes URL credentials, queries and fragments
   from the data it reports. Use the same SPA config on every page. */
(function () {
	try {
		var script = document.currentScript;
		var token = script && script.getAttribute('data-site-token');
		if (!token || !/^[0-9a-f]{32}$/.test(token)) return;
		var beacon = document.createElement('script');
		beacon.defer = true;
		beacon.src = 'https://static.cloudflareinsights.com/beacon.min.js';
		beacon.setAttribute('data-cf-beacon', JSON.stringify({ token: token, spa: true }));
		document.head.appendChild(beacon);
	} catch (e) {}
})();
