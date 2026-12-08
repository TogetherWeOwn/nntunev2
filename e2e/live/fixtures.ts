import { readFileSync } from 'node:fs';
import { test as base, expect, type Locator, type Page } from '@playwright/test';

export { expect };
export const LOVER = '/album/30e9785b-7b50-4d29-b3d1-96fb55e3397f';
export const LIVE = Boolean(process.env.NNTUNE_LIVE_STATE);

type Call = { path: string; status: number; requestId: string | null; traceId: string | null };
type Journey = { step: <T>(name: string, run: () => Promise<T>) => Promise<T>; attach: (name: string, data: unknown) => Promise<void> };

// Every step records its wall time and the API calls (path only, no query,
// no body) that completed while it ran, so a slow step can be traced server-side.
export const test = base.extend<{ journey: Journey }>({
  journey: async ({ page }, use, testInfo) => {
    const calls: Call[] = [];
    const timings: { step: string; ms: number; calls: Call[] }[] = [];
    const brokenImages: { path: string; status: number | 'failed' }[] = [];
    page.on('requestfailed', (request) => { if (request.resourceType() === 'image') brokenImages.push({ path: new URL(request.url()).pathname, status: 'failed' }); });
    page.on('response', (response) => {
      const { pathname } = new URL(response.url());
      if (response.request().resourceType() === 'image' && response.status() >= 400) brokenImages.push({ path: pathname, status: response.status() });
      if (!pathname.startsWith('/v1/') || response.request().resourceType() !== 'fetch') return;
      const headers = response.headers();
      calls.push({ path: pathname, status: response.status(), requestId: headers['x-request-id'] ?? null, traceId: headers['x-trace-id'] ?? null });
    });
    const attach = (name: string, data: unknown) =>
      testInfo.attach(name, { body: JSON.stringify(data, null, 2), contentType: 'application/json' });
    await use({
      attach,
      step: (name, run) => test.step(name, async () => {
        const [from, started] = [calls.length, Date.now()];
        try {
          return await run();
        } finally {
          timings.push({ step: name, ms: Date.now() - started, calls: calls.slice(from) });
        }
      })
    });
    await attach('timings', timings);
    if (brokenImages.length) await attach('broken-image-requests', brokenImages);
  }
});

/** Declares a suite that skips as a whole, without launching a browser, when no session file is configured. */
export function liveSuite(title: string, body: () => void) {
  test.describe(title, () => {
    test.skip(!LIVE, 'NNTUNE_LIVE_STATE is not set');
    body();
  });
}

/** Client-side navigation: a full page load would stop the audio the journey is checking. */
export const navigate = (page: Page, path: string) =>
  page.evaluate((href) => {
    const link = Object.assign(document.createElement('a'), { href });
    document.body.append(link);
    link.click();
    link.remove();
  }, path);

export const audio = (page: Page) => page.locator('audio[data-testid="audio-player"]');

/** Opens Lover, starts its first fulfilled track and waits until it has audibly advanced. Returns the track title. */
export async function playLover(page: Page): Promise<string> {
  await page.goto(LOVER);
  const row = page.getByRole('button', { name: /^\d+\. Play / }).first();
  const label = (await row.getAttribute('aria-label')) ?? '';
  await row.click();
  await expect.poll(() => audio(page).evaluate((a: HTMLAudioElement) => !a.paused && a.currentTime), { timeout: 45_000 }).toBeGreaterThanOrEqual(2);
  return label.replace(/^\d+\. Play /, '');
}

/** Every image is a real cover (decoded, not the placeholder fallback); failing images are attached by URL path. */
export async function expectCovers(journey: Journey, name: string, images: Locator) {
  const failing = () => images.evaluateAll((all) => all.filter((img) => !((img as HTMLImageElement).naturalWidth > 0 && img.getAttribute('data-fallback') !== 'true'))
    .map((img) => ({ src: new URL((img as HTMLImageElement).currentSrc || (img as HTMLImageElement).src, location.href).pathname.slice(0, 200), alt: img.getAttribute('alt'), fallback: img.getAttribute('data-fallback'), naturalWidth: (img as HTMLImageElement).naturalWidth })));
  await expect.poll(() => images.count()).toBeGreaterThan(0);
  try {
    await expect.poll(async () => (await failing()).length).toBe(0);
  } catch (error) {
    await journey.attach(`failing-covers-${name}`, await failing());
    throw error;
  }
}

export const fulfilledAlbums = (): string[] => {
  const path = process.env.NNTUNE_LIVE_FULFILLED;
  const ids: unknown = path ? JSON.parse(readFileSync(path, 'utf8')) : [];
  if (!Array.isArray(ids) || !ids.every((id) => typeof id === 'string' && /^[0-9a-f-]{36}$/i.test(id))) throw new Error('NNTUNE_LIVE_FULFILLED must name a JSON file holding an array of release-group MBIDs');
  return ids;
};
