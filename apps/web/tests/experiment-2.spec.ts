import { test } from '@playwright/test';

test('measure what a seek costs in the default player', async ({ browser }) => {
	test.setTimeout(900_000);
	const script = '../../../tests/experiment-2/default-player.mjs';
	const { measureDefaultPlayer } = await import(script);
	for (const run of [1, 2]) {
		const rows: object[] = await measureDefaultPlayer(() => browser.newPage(), [150, 60, 200, 30, 120, 215, 95, 45]);
		for (const row of rows) console.log(`SEEK-COST ${JSON.stringify({ run, ...row })}`);
	}
	console.log(`SEEK-COST ${JSON.stringify({ chromium: browser.version() })}`);
});
