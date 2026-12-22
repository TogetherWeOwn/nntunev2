import { expect, test, type Page } from '@playwright/test';

async function openPlayer(page: Page): Promise<void> {
	await page.route('**/api/demo/audio**', (route) =>
		route.fulfill({
			status: 200,
			contentType: 'audio/wav',
			headers: { 'accept-ranges': 'bytes' },
			body: Buffer.alloc(2048, 7)
		})
	);
	await page.addInitScript(() => {
		const captured = new Map<string, (() => void) | null>();
		(window as unknown as { __mediaHandlers: Map<string, (() => void) | null> }).__mediaHandlers =
			captured;
		if ('mediaSession' in navigator) {
			const original = navigator.mediaSession.setActionHandler.bind(navigator.mediaSession);
			navigator.mediaSession.setActionHandler = (action, handler) => {
				captured.set(action, handler as (() => void) | null);
				try {
					original(action, handler);
				} catch {
					// Headless engines may reject some actions; capture is the point.
				}
			};
		}
	});
	await page.goto('/demo/player');
	await expect(page.locator('html')).toHaveAttribute('data-hydrated', '');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
}

async function queueOrder(page: Page): Promise<(string | null)[]> {
	return page
		.getByTestId('queue-item')
		.evaluateAll((items) => items.map((item) => item.getAttribute('data-track-id')));
}

async function mediaMetadata(page: Page) {
	return page.evaluate(() => {
		const metadata = navigator.mediaSession?.metadata;
		if (!metadata) return null;
		return {
			title: metadata.title,
			artist: metadata.artist,
			artwork: metadata.artwork?.map((a) => a.src) ?? []
		};
	});
}

test('3-track queue plays through with next/prev and track end', async ({ page }) => {
	await openPlayer(page);

	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
	const audio = page.getByTestId('demo-audio');
	await expect(audio).toHaveAttribute('src', '/api/demo/audio');

	await page.getByTestId('player-next').click();
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect(audio).toHaveAttribute('src', '/api/demo/audio?track=second-signal');

	await audio.evaluate((el: HTMLAudioElement) => el.dispatchEvent(new Event('ended')));
	await expect(page.getByTestId('now-playing')).toContainText('Third Light');

	await page.getByTestId('player-next').click();
	await expect(page.getByTestId('now-playing')).toContainText('Third Light');
	await expect(page.getByTestId('player-status')).toContainText('ended');

	await page.getByTestId('player-prev').click();
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect(page.getByTestId('player-status')).not.toContainText('ended');
});

test('queue panel adds, clears and reorders; order persists in-session', async ({ page }) => {
	await openPlayer(page);
	expect(await queueOrder(page)).toEqual(['demo-track', 'second-signal', 'third-light']);

	await page.getByTestId('queue-move-up-third-light').click();
	await page.getByTestId('queue-move-up-third-light').click();
	expect(await queueOrder(page)).toEqual(['third-light', 'demo-track', 'second-signal']);
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');

	await page.reload();
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	await expect.poll(() => queueOrder(page)).toEqual(['third-light', 'demo-track', 'second-signal']);
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');

	await page.getByTestId('queue-clear').click();
	await expect(page.getByTestId('queue-item')).toHaveCount(0);
	await expect(page.getByTestId('now-playing')).toContainText('Queue is empty');

	await page.getByTestId('queue-add-second-signal').click();
	await page.getByTestId('queue-add-demo-track').click();
	expect(await queueOrder(page)).toEqual(['second-signal', 'demo-track']);
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect(page.getByTestId('queue-add-second-signal')).toBeDisabled();
});

test('MediaSession metadata and OS next/prev handlers follow the current track', async ({ page }) => {
	await openPlayer(page);

	await expect.poll(async () => (await mediaMetadata(page))?.title).toBe('Demo track');
	const first = await mediaMetadata(page);
	expect(first?.title).toBe('Demo track');
	expect(first?.artist).toBe('Fixture Band');
	expect(first?.artwork[0]).toContain('placeholder-artwork.svg');

	await page.evaluate(() => {
		const handlers = (window as unknown as { __mediaHandlers: Map<string, (() => void) | null> })
			.__mediaHandlers;
		const next = handlers.get('nexttrack');
		if (!next) throw new Error('nexttrack handler not wired');
		next();
	});
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');

	await expect.poll(async () => (await mediaMetadata(page))?.title).toBe('Second Signal');
	const second = await mediaMetadata(page);
	expect(second?.title).toBe('Second Signal');
	expect(second?.artist).toBe('Fixture Band');
	expect(second?.artwork[0]).toContain('/api/demo/artwork');

	await page.evaluate(() => {
		const handlers = (window as unknown as { __mediaHandlers: Map<string, (() => void) | null> })
			.__mediaHandlers;
		const previous = handlers.get('previoustrack');
		if (!previous) throw new Error('previoustrack handler not wired');
		previous();
	});
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
	await expect.poll(async () => (await mediaMetadata(page))?.title).toBe('Demo track');
});
