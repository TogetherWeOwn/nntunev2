import { mkdirSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import type { Browser, BrowserContext, Page, Request, TestInfo } from '@playwright/test';

export const PRIVATE_STAGING_DIAGNOSTICS = fileURLToPath(new URL('../private-staging-diagnostics/', import.meta.url));
export const INVITE_TO_FIRST_AUDIO_MS = 'invite_to_first_audio_ms';
export const INVITE_TO_FIRST_AUDIO_LIMIT_MS = 60_000;

export const privateStepTimeout = {
  'build-identity': 60_000,
  'missing invite refusal': 45_000,
  'invite redemption and Library arrival': 120_000,
  'upload-to-library': 180_000,
  'anonymous-refused': 60_000,
  'unlisted-refused': 120_000,
  'curated selection': 90_000,
  'select uploaded track': 20_000,
  'select companion track': 20_000,
  'wait for current queue item': 20_000,
  'start browser playback': 25_000,
  'wait for audio advancement': 20_000,
  play: 120_000,
  seek: 90_000,
  queue: 120_000,
  'video-off': 45_000,
  // The fixture can start up to eight minutes ahead of its cohort cutoff.
  'fresh track works before cutoff': 540_000,
  'revoked-or-expired-refused': 120_000,
  'build-identity-final': 60_000,
} as const;

export type PrivatePhase = keyof typeof privateStepTimeout;

export function isPrivatePhase(title: string): title is PrivatePhase {
  return Object.hasOwn(privateStepTimeout, title);
}

const origin = 'https://staging.nntune.com';
const routes = new Map([
  ['/api/build', 'web-build'], ['/healthz', 'api-build'], ['/library', 'library-page'],
  ['/api/library', 'library'], ['/v1/library', 'library'], ['/now-playing', 'now-playing'],
  ['/v1/auth/passkey/register/start', 'invite-start'], ['/v1/auth/passkey/register/finish', 'invite-finish'],
  ['/v1/me/likes/session', 'session-binding'], ['/v1/admin/private-trial/upload', 'upload'], ['/v1/plays', 'play'],
]);
const layoutLabels = ['Library track', 'Queue item', 'Play control'];

function beginNetworkSummary(context: BrowserContext) {
  const counts = new Map<string, { method: string; route: string; status: number; count: number }>();
  function record(request: Request, status: number) {
    const url = new URL(request.url());
    if (url.origin !== origin || !Number.isInteger(status) || status < 0 || status > 599) return;
    const route = routes.get(url.pathname) ?? (url.pathname.startsWith('/v1/plays/media/') ? 'media' : undefined);
    if (!route) return;
    const verb = request.method();
    const method = verb === 'GET' || verb === 'POST' || verb === 'HEAD' ? verb : 'other';
    const key = `${method} ${route} ${status}`;
    const existing = counts.get(key);
    if (existing) existing.count = Math.min(existing.count + 1, 10_000);
    else if (counts.size < 128) counts.set(key, { method, route, status, count: 1 });
  }
  context.on('response', (response) => record(response.request(), response.status()));
  context.on('requestfailed', (request) => record(request, 0));
  return () => [...counts.values()];
}

async function screenshotLayout(page: Page, browser: Browser, path: string) {
  // Copy geometry and control state into a new blank page. Source page pixels,
  // text, attributes, resources and credentials never enter the screenshot.
  const measured = await page.evaluate(() => {
    const groups = [
      ['Library track', '[data-testid="library-item"] button.nt-library-row'],
      ['Queue item', '[data-testid="queue-item"]'],
      ['Play control', '[data-testid="player-play-pause"]'],
    ];
    return groups.flatMap(([label, selector]) =>
      Array.from(document.querySelectorAll(selector!)).slice(0, 3).map((element) => {
        const { x, y, width, height } = element.getBoundingClientRect();
        const inViewport = x >= 0 && y >= 0 && x + width <= innerWidth && y + height <= innerHeight;
        const hit = inViewport && document.elementFromPoint(x + width / 2, y + height / 2);
        return { label, x, y, width, height, covered: Boolean(hit && !element.contains(hit)),
          disabled: element.matches(':disabled, [aria-disabled="true"]') };
      }),
    );
  });
  const shapes = measured.slice(0, 9).filter(({ label, x, y, width, height }) =>
    label !== undefined && layoutLabels.includes(label) &&
    [x, y, width, height].every((n) => Number.isFinite(n) && Math.abs(n) <= 8_192))
    .map(({ label, x, y, width, height, covered, disabled }) =>
      ({ label, x, y, width, height, covered: covered === true, disabled: disabled === true }));
  const viewport = page.viewportSize();
  if (!viewport) return;
  const clean = await browser.newPage({ viewport });
  try {
    await clean.evaluate((controls) => {
      document.body.style.cssText = 'background:#f1f5f9;color:#111827;font:14px sans-serif';
      document.body.append('Redacted browser layout at failure');
      for (const { label, x, y, width, height, covered, disabled } of controls) {
        const box = document.createElement('div');
        box.style.cssText = `position:absolute;box-sizing:border-box;overflow:hidden;border:2px solid #334155;left:${x}px;top:${y}px;width:${width}px;height:${height}px;background:#e2e8f0`;
        box.textContent = `${label}${covered ? ' (covered)' : disabled ? ' (disabled)' : ''}`;
        document.body.append(box);
      }
    }, shapes);
    await clean.screenshot({ path, timeout: 5_000 });
  } finally {
    await clean.close();
  }
}

export function observePrivateBrowser(context: BrowserContext, directory = PRIVATE_STAGING_DIAGNOSTICS) {
  const summary = beginNetworkSummary(context);
  return async (page: Page, browser: Browser, info: TestInfo) => {
    mkdirSync(directory, { recursive: true, mode: 0o700 });
    const use = info.project.use;
    const cookies = await context.cookies(origin).catch(() => []);
    const order = info.annotations.find(({ type }) => type === 'private-rendered-order')?.description;
    writeFileSync(`${directory}/network-summary.json`, JSON.stringify({
      browser: {
        viewport: page.viewportSize(), headless: use.headless !== false, serviceWorkersBlocked: use.serviceWorkers === 'block',
        explicitAutoplayPolicy: (use.launchOptions?.args ?? []).some((arg) => arg.startsWith('--autoplay-policy=')),
        sessionCookiePresent: cookies.some(({ name }) => name === '__Host-nntune-session'),
        accessCookiePresent: cookies.some(({ name }) => name === 'CF_Authorization'),
        renderedOrder: order === 'upload-first' || order === 'companion-first' ? order : 'unobserved',
      },
      responses: summary(),
    }), { mode: 0o600 });
    await screenshotLayout(page, browser, `${directory}/screenshot.png`);
  };
}
