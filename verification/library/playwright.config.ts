import { defineConfig } from './playwright.ts';
import { buildPilotPlaywrightConfig } from './playwright-configs.mjs';

export default defineConfig(buildPilotPlaywrightConfig());
