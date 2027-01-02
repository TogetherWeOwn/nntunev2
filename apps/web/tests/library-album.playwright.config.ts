import { defineConfig } from '@playwright/test';

export default defineConfig<{ privateMediaPort: number }>({
	testDir: '.',
	testMatch: 'library-album-links.spec.ts',
	workers: 1,
	use: { privateMediaPort: 43701 }
});
