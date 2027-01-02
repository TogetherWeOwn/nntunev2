import { createRequire } from 'node:module';
import type * as Playwright from '../../apps/web/node_modules/@playwright/test/index.js';

const requireFromWeb = createRequire(new URL('../../apps/web/package.json', import.meta.url));
const playwright = requireFromWeb('@playwright/test') as typeof Playwright;

export const { defineConfig, expect, test } = playwright;
export type {
	BrowserContext,
	Locator,
	Page,
	Request,
	Route
} from '../../apps/web/node_modules/@playwright/test/index.js';
