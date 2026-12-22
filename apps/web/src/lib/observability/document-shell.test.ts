import { afterEach, expect, it, vi } from 'vitest';
import { serveDocumentShell } from './document-shell.js';

const html = '<html><head><title>NNTune</title></head><body></body></html>';
const csp = "default-src 'self'; frame-ancestors 'none'";
const shells = { '/auth/magic': { html, csp } };
const sha = 'a'.repeat(40);
const token = 'ab'.repeat(16);

afterEach(() => vi.restoreAllMocks());

it('serves a query-independent document with runtime RUM, CSP and a trace reference', async () => {
	const log = vi.spyOn(console, 'log').mockImplementation(() => {});
	const request = new Request('https://web.test/auth/magic?token=synthetic-secret', {
		headers: { 'cf-ray': 'abcdef0123456789-CDG' }
	});
	const response = serveDocumentShell(request, shells, sha, token)!;
	const body = await response.text();
	expect(body).toBe(html.replace('</head>',
		`<script defer src="/rum-init.js" data-site-token="${token}"></script></head>`));
	expect(response.headers.get('content-security-policy')).toBe(csp);
	expect(response.headers.get('referrer-policy')).toBe('no-referrer');
	expect(response.headers.get('x-request-id')).toBe('abcdef0123456789');
	expect(log).toHaveBeenCalledWith(expect.objectContaining({ fields: expect.objectContaining({
		route: '/auth/magic', request_id: 'abcdef0123456789', build_sha: sha
	}) }));
	expect(JSON.stringify(log.mock.calls)).not.toContain('synthetic-secret');
	expect(await serveDocumentShell(request, shells, sha, undefined)!.text()).toBe(html);
});

it('adds the WebAssembly token to a shell policy only when the protected player is not off', () => {
	vi.spyOn(console, 'log').mockImplementation(() => {});
	const scriptCsp = "default-src 'self'; script-src 'self' 'sha256-x'; frame-ancestors 'none'";
	const scripted = { '/auth/magic': { html, csp: scriptCsp } };
	const policy = (mode?: string) => serveDocumentShell(
		new Request('https://web.test/auth/magic'), scripted, sha, token, mode
	)!.headers.get('content-security-policy');
	for (const mode of [undefined, 'off', 'yes']) expect(policy(mode)).toBe(scriptCsp);
	for (const mode of ['admin', 'on']) {
		expect(policy(mode)).toBe("default-src 'self'; script-src 'wasm-unsafe-eval' 'self' 'sha256-x'; frame-ancestors 'none'");
	}
});

it('serves document headers for HEAD and delegates unmatched requests', () => {
	vi.spyOn(console, 'log').mockImplementation(() => {});
	const url = 'https://web.test/auth/magic';
	const head = serveDocumentShell(new Request(url, { method: 'HEAD' }), shells, sha, token)!;
	expect(head.body).toBeNull();
	expect(head.headers.get('content-security-policy')).toBe(csp);
	expect(serveDocumentShell(new Request(url, { method: 'POST' }), shells, sha, token)).toBeUndefined();
	for (const path of ['/auth/magic/', '/api/build', '/constructor', '/missing']) {
		expect(serveDocumentShell(new Request(`https://web.test${path}`), shells, sha, token)).toBeUndefined();
	}
});
