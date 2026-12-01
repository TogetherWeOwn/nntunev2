import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { expect, test } from '@playwright/test';
import { observePrivateBrowser } from '../../helpers/private-staging-diagnostics.js';

test('private browser diagnostics retain geometry and counts while withholding source values', async ({ browser }, info) => {
  const directory = mkdtempSync(join(tmpdir(), 'private-journey-diagnostics-'));
  try {
    async function capture(canary: string) {
      const page = await browser.newPage({ viewport: { width: 800, height: 600 }, serviceWorkers: 'block' });
      try {
        const origin = 'https://staging.nntune.com';
        await page.context().addCookies([{ url: origin, name: '__Host-nntune-session', value: canary }]);
        const collect = observePrivateBrowser(page.context(), directory);
        await page.route('**/*', async (route) => {
          if (route.request().isNavigationRequest()) {
            await route.fulfill({ contentType: 'text/html', body:
              `<div data-testid="library-item"><button class="nt-library-row" style="width:220px">${canary}</button></div>` });
          } else {
            await route.fulfill({ status: 206, body: canary });
          }
        });
        await page.goto(`${origin}/library?invite=${canary}`);
        await page.evaluate((path) => fetch(path).then((response) => response.text()), `/v1/plays/media/${canary}?token=${canary}`);
        await collect(page, browser, info);
        const network = readFileSync(join(directory, 'network-summary.json'), 'utf8');
        expect(network).not.toContain(canary);
        expect(JSON.parse(network)).toMatchObject({
          browser: { viewport: { width: 800, height: 600 }, sessionCookiePresent: true },
          responses: [
            { route: 'library-page', method: 'GET', status: 200, count: 1 },
            { route: 'media', method: 'GET', status: 206, count: 1 },
          ],
        });
        return readFileSync(join(directory, 'screenshot.png'));
      } finally {
        await page.close();
      }
    }
    const screenshot = await capture('synthetic-secret-first');
    expect(screenshot.subarray(0, 8).toString('hex')).toBe('89504e470d0a1a0a');
    expect((await capture('another-synthetic-secret')).equals(screenshot)).toBe(true);
  } finally {
    rmSync(directory, { recursive: true });
  }
});
