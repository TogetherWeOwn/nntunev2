import { describe, expect, it } from 'vitest';

import { firstLoadTitleRoutes, withFirstLoadTitle } from './first-load-titles.js';

const sources = import.meta.glob('/src/routes/**/+{page,layout}.ts', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;
const pages = Object.keys(import.meta.glob('/src/routes/**/+page.svelte'));
const routeOf = (file: string) => file.replace(/^\/src\/routes/, '').replace(/\/\+page\.svelte$/, '') || '/';

describe('first-load titles', () => {
	it('names every client-rendered route', () => {
		const clientRendered = Object.entries(sources)
			.filter(([, source]) => /export const ssr = false/.test(source))
			.flatMap(([file]) => {
				const dir = file.replace(/\/\+(page|layout)\.ts$/, '');
				return file.endsWith('+layout.ts') ? pages.filter((page) => page.startsWith(dir + '/')) : [`${dir}/+page.svelte`];
			})
			.map(routeOf);
		expect(clientRendered.length).toBeGreaterThan(0);
		expect(clientRendered.filter((route) => !firstLoadTitleRoutes.includes(route))).toEqual([]);
	});

	it('adds one title to an untitled shell and keeps a rendered one', () => {
		expect(withFirstLoadTitle('<head><meta charset="utf-8"></head><body></body>', '/home')).toBe('<head><meta charset="utf-8"><title>Home — NNTune</title></head><body></body>');
		expect(withFirstLoadTitle('<head><title>Settings — NNTune</title></head>', '/settings')).toBe('<head><title>Settings — NNTune</title></head>');
		expect(withFirstLoadTitle('<head><title>Creek — NNTune</title></head>', '/track/[mbid]')).toBe('<head><title>Creek — NNTune</title></head>');
		expect(withFirstLoadTitle('<head></head>', '/settings')).toBe('<head></head>');
		expect(withFirstLoadTitle('<body>later chunk</body>', '/home')).toBe('<body>later chunk</body>');
	});
});
