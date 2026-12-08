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
    page.on('response', (response) => {
      const { pathname } = new URL(response.url());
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

/** Every image is a real cover (decoded, not the placeholder fallback). */
export async function expectCovers(images: Locator) {
  await expect.poll(() => images.count()).toBeGreaterThan(0);
  await expect.poll(() => images.evaluateAll((all) =>
    all.filter((img) => !((img as HTMLImageElement).naturalWidth > 0 && img.getAttribute('data-fallback') !== 'true')).length)).toBe(0);
}

export const fulfilledAlbums = (): string[] => {
  const path = process.env.NNTUNE_LIVE_FULFILLED;
  const ids: unknown = path ? JSON.parse(readFileSync(path, 'utf8')) : [];
  if (!Array.isArray(ids) || !ids.every((id) => typeof id === 'string' && /^[0-9a-f-]{36}$/i.test(id))) throw new Error('NNTUNE_LIVE_FULFILLED must be a JSON array of release MBIDs');
  return ids;
};
