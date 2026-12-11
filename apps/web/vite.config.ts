/// <reference types="vitest/config" />
import adapter from '@sveltejs/adapter-cloudflare';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig, loadEnv } from 'vite';
import { minify } from 'terser';

import { cspSources } from './src/lib/security/headers.js';
import { YOUTUBE_API_ORIGIN, YOUTUBE_EMBED_ORIGIN } from './src/lib/player/musicVideo.js';
import { TURNSTILE_ORIGIN } from './src/lib/turnstile.js';
import { CLOUDFLARE_BEACON_SRC as CLOUDFLARE_BEACON, CLOUDFLARE_RUM_ORIGIN } from './src/lib/observability/web-analytics.js';
import { documentPaths, withDocumentShells } from './document-shells.mjs';

const buildSha =
	(globalThis as { process?: { env?: Record<string, string | undefined> } }).process?.env
		?.BUILD_SHA ||
	(globalThis as { process?: { env?: Record<string, string | undefined> } }).process?.env
		?.GITHUB_SHA ||
	'unknown';

export default defineConfig(({ command, mode, isPreview }) => {
	const videoFixtures = mode === 'browser-fixtures';
	const rawEnvDir = decodeURIComponent(new URL('.', import.meta.url).pathname);
	const envDir = rawEnvDir.replace(/^\/([A-Za-z]:\/)/, '$1');
	const isProductionBuild = command === 'build' || mode === 'production';
	const apiSources = cspSources(loadEnv(mode, envDir, '').PUBLIC_API_BASE_URL ?? '', {
		allowHttpLoopback: !isProductionBuild
	}).map(
		(source) => source.replaceAll("'", '') as 'self' | `${string}://${string}.${string}`
	);

	return {
		resolve: videoFixtures ? { alias: {
			'#lib/player/AudioPlaybackView.svelte': `${envDir}src/lib/player/MusicVideoPlaybackView.svelte`
		} } : undefined,
		define: {
			__BUILD_SHA__: JSON.stringify(buildSha)
		},
		plugins: [
			{
				name: 'compress-production-chunks',
				apply: 'build',
				enforce: 'post',
				renderChunk: {
					order: 'post',
					async handler(code, _chunk, options) {
						if (options.format !== 'es') return null;
						const result = await minify(code, {
							module: true,
							ecma: 2020,
							compress: { passes: 3 },
							sourceMap: { asObject: true }
						});
						if (result.code === undefined) {
							throw new Error('Production compression returned no code');
						}
						return { code: result.code, map: result.map ? JSON.stringify(result.map) : null };
					}
				}
			},
			sveltekit({
				compilerOptions: {
					runes: ({ filename }) =>
						filename.split(/[/\\]/).includes('node_modules') ? undefined : true
				},

				adapter: withDocumentShells(adapter(isPreview && videoFixtures ? { platformProxy: { persist: false } } : undefined), buildSha),
				prerender: { entries: documentPaths, crawl: false },

				csp: {
					mode: 'auto',
					directives: {
						'default-src': ['self'],
						'script-src': [
							'self',
							CLOUDFLARE_BEACON,
							`${CLOUDFLARE_BEACON}/`,
							TURNSTILE_ORIGIN,
							...(videoFixtures ? [YOUTUBE_API_ORIGIN] as const : [])
						],
						'frame-src': ['self', TURNSTILE_ORIGIN, ...(videoFixtures ? [YOUTUBE_EMBED_ORIGIN] as const : [])],
						// Svelte 5 SSR emits `onerror="this.__e=event"`
						// capture attributes for non-delegatable events, and
						// the browser blocks them without `unsafe-hashes` plus their
						// hash. Recompute after a Svelte upgrade:
						// echo -n 'this.__e=event' | openssl dgst -sha256 -binary | openssl base64 -A
						'script-src-attr': [
							'unsafe-hashes',
							'sha256-7dQwUgLau1NFCCGjfn9FsYptB6ZtWxJin6VohGIu20I='
						],
						'style-src': ['self'],
						// `style-src-attr 'unsafe-inline'` covers style attributes
						// (Svelte `style:` directives), which nonces cannot; style
						// *elements* stay nonce-only.
						'style-src-attr': ['unsafe-inline'],
						'img-src': ['self', 'data:', 'blob:'],
						'media-src': apiSources,
						'connect-src': [...apiSources, CLOUDFLARE_RUM_ORIGIN],
						'font-src': ['self'],
						'worker-src': ['self'],
						'manifest-src': ['self'],
						'object-src': ['none'],
						'base-uri': ['self'],
						'form-action': ['self'],
						'frame-ancestors': ['none']
					}
				}
			})
		],
		test: {
			include: ['src/**/*.test.ts']
		}
	};
});
