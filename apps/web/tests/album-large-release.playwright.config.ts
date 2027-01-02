import { defineConfig } from '@playwright/test';

export default defineConfig<{ privateMediaPort: number }>({
	testDir: '.',
	testMatch: ['album-large-release.spec.ts', 'library-album-links.spec.ts'],
	workers: 1,
	use: { privateMediaPort: 43702 }
});
