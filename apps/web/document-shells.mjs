import { readFileSync, renameSync, unlinkSync, writeFileSync } from 'node:fs';
import { getRequest, setResponse } from '@sveltejs/kit/node';
import { loadEnv } from 'vite';
import { parseBuildSha } from './src/lib/build.js';
import { serveDocumentShell } from './src/lib/observability/document-shell.js';
import { isGuestRoute } from './src/lib/shell/public-routes.js';

/** @type {`/${string}`[]} */
export const documentPaths = [
	'/', '/auth/magic', '/login', '/signup'
];

for (const path of documentPaths) {
	if (!isGuestRoute(path)) throw new Error(`Cannot prerender a member document: ${path}`);
}

const directory = 'cloudflare-tmp';
const shellManifest = 'document-shells.json';
const fallbackWorker = 'document-kit-worker.js';
const cspMeta = /<meta http-equiv="content-security-policy" content="([^"]*)">/;

/** @param {import('@sveltejs/kit').Adapter} cloudflare @param {string} buildSha */
export function withDocumentShells(cloudflare, buildSha) {
	/** @type {import('vite').Plugin} */
	const preview = {
		name: 'nntune-document-shell-preview',
		configurePreviewServer(server) {
			const file = `${server.config.root}/.svelte-kit/${directory}/${shellManifest}`;
			const { shells, sha } = JSON.parse(readFileSync(file, 'utf8'));
			const { CF_WEB_ANALYTICS_TOKEN, PROTECTED_PLAYER } = loadEnv(server.config.mode, server.config.envDir, '');
			server.middlewares.use((req, res, next) => {
				const { method, headers } = /** @type {{method?: string, headers: {host?: string}}} */ (req);
				if (method !== 'GET' && method !== 'HEAD') return next();
				const request = getRequest({ base: `http://${headers.host}`, request: req, response: res });
				const response = serveDocumentShell(request, shells, sha, CF_WEB_ANALYTICS_TOKEN, PROTECTED_PLAYER);
				if (response) return setResponse(res, response);
				next();
			});
		}
	};

	/** @type {import('@sveltejs/kit').Adapter} */
	const adapter = {
		...cloudflare,
		vite(context) {
			const config = typeof cloudflare.vite === 'function' ? cloudflare.vite(context) : cloudflare.vite;
			const plugins = config?.plugins;
			return Array.isArray(plugins)
				? { ...config, plugins: [...plugins, preview] }
				: { ...config, plugins: { ...plugins, pre: [...(plugins?.pre ?? []), preview] } };
		},
		async adapt(builder) {
			const { directives, reportOnly } = builder.config.csp;
			const frameAncestors = directives?.['frame-ancestors'];
			if (frameAncestors?.length !== 1 || frameAncestors[0] !== 'none' ||
				directives?.['report-uri'] || directives?.sandbox || Object.values(reportOnly ?? {}).some(Boolean)) {
				throw new Error('The prerendered document adapter must preserve the configured HTTP-only CSP directives');
			}
			const members = [...builder.prerendered.pages.keys()].filter((path) => !documentPaths.some((known) => known === path));
			if (members.length) throw new Error(`Cannot prerender a member document: ${members.join(', ')}`);
			const pages = builder.getBuildDirectory('output/prerendered/pages');
			const shells = Object.fromEntries(documentPaths.map((path) => {
				const page = builder.prerendered.pages.get(path);
				if (!page) throw new Error(`Missing prerendered document for ${path}`);
				const file = `${pages}/${page.file}`;
				const html = readFileSync(file, 'utf8');
				const match = cspMeta.exec(html);
				if (!match) throw new Error(`Missing prerendered CSP for ${path}`);
				// SvelteKit omits frame-ancestors from its meta policy.
				const csp = match[1].replaceAll('&amp;', '&') + "; frame-ancestors 'none'";
				// Cloudflare serves a matching asset without running the Worker, which would drop the CSP header and beacon.
				unlinkSync(file);
				return [path, { html: html.replace(match[0], ''), csp }];
			}));
			await cloudflare.adapt({
				...builder,
				prerendered: {
					...builder.prerendered,
					paths: builder.prerendered.paths.filter((path) => !Object.hasOwn(shells, path))
				}
			});
			const output = builder.getBuildDirectory(directory);
			writeFileSync(`${output}/${shellManifest}`, JSON.stringify({ sha: parseBuildSha(buildSha), shells }));
			const worker = builder.getBuildDirectory('cloudflare/_worker.js');
			renameSync(worker, `${output}/${fallbackWorker}`);
			writeFileSync(worker, `
import manifest from '../${directory}/${shellManifest}';
import { serveDocumentShell } from '../../src/lib/observability/document-shell.ts';
import { finishUnreferencedWebError } from '../../src/lib/observability/web-request.ts';

export default {
	async fetch(request, env) {
		const start = Date.now();
		const shell = serveDocumentShell(request, manifest.shells, manifest.sha, env.CF_WEB_ANALYTICS_TOKEN, env.PROTECTED_PLAYER);
		if (shell) return shell;
		const { default: kit } = await import('../${directory}/${fallbackWorker}');
		const response = await kit.fetch(request, env);
		if (env.WEB_VERSION && ['admin', 'on'].includes(env.PROTECTED_PLAYER) && new URL(request.url).pathname === '/api/build') {
			response.headers.set('x-nntune-web-version', env.WEB_VERSION.id);
		}
		return finishUnreferencedWebError(response, request, start, manifest.sha);
	}
};
`);
		}
	};
	return adapter;
}
