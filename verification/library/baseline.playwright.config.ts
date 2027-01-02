import { defineConfig } from './playwright.ts';
import { buildBaselinePlaywrightConfig } from './playwright-configs.mjs';

export default defineConfig(buildBaselinePlaywrightConfig());
