export const SECURITY_HEADERS: Readonly<Record<string, string>> = Object.freeze({
	'Strict-Transport-Security': 'max-age=31536000; includeSubDomains',
	'X-Content-Type-Options': 'nosniff',
	'X-Frame-Options': 'DENY',
	'Referrer-Policy': 'no-referrer',
	'Permissions-Policy': 'camera=(), microphone=(), geolocation=()'
});

export const EMBED_ROUTE = '/embed/[kind]/[id]';

export function allowFraming(response: Response): Response {
	response.headers.delete('X-Frame-Options');
	const csp = response.headers.get('content-security-policy');
	if (csp) response.headers.set('content-security-policy', csp.replace("frame-ancestors 'none'", 'frame-ancestors *'));
	return response;
}

// The protected player decodes in WebAssembly, which script-src allows only with 'wasm-unsafe-eval'.
export function withProtectedPlayerCsp(csp: string, mode: string | undefined): string {
	return mode === 'admin' || mode === 'on'
		? csp.replace(/(^|;\s*)script-src(?=\s)/, "$& 'wasm-unsafe-eval'")
		: csp;
}

export function parseApiBaseUrl(value: string, allowHttpLoopback = false): URL | null {
	const base = value.trim();
	if (base === '') return null;

	const authority = /^https?:\/\/([^/]+)/i.exec(base)?.[1];
	if (!authority || authority.includes('@') || /[\u0000-\u0020\u007f\\?#]/.test(base)) throw new Error('Invalid API base URL');
	let url: URL;
	try {
		url = new URL(base);
	} catch {
		throw new Error('Invalid API base URL');
	}
	// URL host parsing alone allows punctuation that delimits CSP directives and policies.
	const host = url.hostname;
	if (!/^(?:[a-z0-9.-]+|\[[a-f0-9:]+\])$/i.test(host)) throw new Error('Invalid API base URL host');
	if (url.protocol === 'https:' || (allowHttpLoopback && url.protocol === 'http:' &&
		(host === 'localhost' || host === '127.0.0.1' || host === '[::1]'))) return url;
	throw new Error('API base URL must use HTTPS');
}

export function cspSources(apiBaseUrl: string, options?: { allowHttpLoopback?: boolean }): string[] {
	const url = parseApiBaseUrl(apiBaseUrl, options?.allowHttpLoopback);
	return url ? ["'self'", url.origin] : ["'self'"];
}
