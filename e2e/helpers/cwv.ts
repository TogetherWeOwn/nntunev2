import type { APIResponse, Page, Request } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { gzipSync } from 'node:zlib';
import type { CLSMetric, INPMetric, LCPMetric } from 'web-vitals';

type Vitals = Partial<Record<'LCP' | 'INP' | 'CLS', number>>;
type Stage = 'account' | 'navigation' | 'load' | 'interaction' | 'no interactive control' |
  'weight' | 'vitals' | 'INP not recorded' | 'complete';

declare global {
  interface Window {
    nntuneLabVitals?: Vitals;
  }
}

const maxRequests = 256;
const maxBodyBytes = 16 * 1024 * 1024;
const interactiveControl = ':is(a[href], button, input:not([type=hidden]), select, textarea, summary, ' +
  'audio[controls], video[controls], [tabindex]:not([tabindex^="-"]), [contenteditable=true], [role=button], [role=link], ' +
  '[role=checkbox], [role=radio], [role=switch], [role=slider], [role=combobox])' +
  ':visible:not(:disabled, [aria-disabled=true], [inert], [inert] *)';

function installVitals(webVitals: typeof import('web-vitals')) {
  const values: Vitals = {};
  window.nntuneLabVitals = values;
  const report = ({ name, value }: CLSMetric | INPMetric | LCPMetric) => {
    values[name] = value;
  };
  const options = { reportAllChanges: true };
  webVitals.onLCP(report, options);
  webVitals.onCLS(report, options);
  webVitals.onINP(report, { ...options, durationThreshold: 16 });
}

export const cwvTargets = { pageGzip: 100_000, LCP: 1_000, INP: 100, CLS: 0.02 } as const;

export function emptyCwvSample() {
  return {
    stage: 'navigation' as Stage,
    pageGzip: null as number | null,
    jsGzip: null as number | null,
    LCP: null as number | null,
    INP: null as number | null,
    CLS: null as number | null,
    // Gzip bytes by resource type, so a run shows what the weight is made of.
    byType: undefined as Record<string, number> | undefined,
  };
}

type CwvSample = Omit<ReturnType<typeof emptyCwvSample>, 'byType'> & { byType?: Record<string, number> };
type ProxyResponses = WeakMap<Request, Pick<APIResponse, 'body' | 'status'>>;

export function cwvSampleResult(sample: CwvSample) {
  const { stage, pageGzip, jsGzip, LCP, INP, CLS } = sample;
  if (stage !== 'complete' || !pageGzip || !jsGzip || jsGzip > pageGzip ||
      [pageGzip, jsGzip, LCP, INP, CLS].some((value) => value === null || !Number.isFinite(value) || value < 0)) {
    return 'incomplete';
  }
  const overTarget = Object.entries(cwvTargets).some(([name, limit]) =>
    (sample[name as keyof typeof cwvTargets] ?? Infinity) > limit,
  );
  return overTarget ? 'over target' : 'within targets';
}

export function isDemoAudioPreload(request: Request, pageUrl: URL) {
  const url = new URL(request.url());
  return pageUrl.pathname === '/demo/player' && url.origin === pageUrl.origin && url.pathname === '/api/demo/audio' &&
    request.method() === 'GET' && request.resourceType() === 'media';
}

async function gzipWeight(requests: readonly Request[], pageUrl: URL, proxyResponses?: ProxyResponses) {
  const { pathname, origin } = pageUrl;
  let pageGzip = 0;
  let jsGzip = 0;
  let decodedBytes = 0;
  const byType: Record<string, number> = {};
  for (const request of requests) {
    const response = await request.response();
    if (!response) return null;
    const status = response.status();
    let bodySource: Pick<APIResponse, 'body'> = response;
    const failure = request.failure();
    if (failure) {
      // Chromium can cancel the Range after reading the preloaded metadata,
      // leaving no body in CDP. The Access proxy has the complete 206 body.
      const fetched = proxyResponses?.get(request);
      if (failure.errorText !== 'net::ERR_ABORTED' || status !== 206 || fetched?.status() !== status ||
          !isDemoAudioPreload(request, pageUrl)) return null;
      bodySource = fetched;
    }
    if (request.redirectedTo() || [204, 205].includes(status)) continue;
    // Pricing renders a static mirror for signed-out visitors after this 401.
    const anonymousPlans = pathname === '/pricing' && status === 401 &&
      request.method() === 'GET' && request.url() === `${origin}/v1/plans`;
    // The demo intentionally loads broken artwork to exercise its fallbacks.
    // Count those response bodies in the cold load.
    const demoArtwork = pathname === '/demo/player' && status === 404 &&
      request.method() === 'GET' && request.resourceType() === 'image' &&
      [`${origin}/api/demo/missing-artwork.jpg`, `${origin}/api/demo/fallback-artwork.jpg`].includes(request.url());
    // A media Range is a normal startup payload. Other unexpected failures
    // or cache validations cannot prove the normal cold-load weight.
    if (![200, 206].includes(status) && !anonymousPlans && !demoArtwork) return null;
    if ((await request.sizes()).responseBodySize > maxBodyBytes) return null;
    const body = await bodySource.body();
    decodedBytes += body.byteLength;
    if (decodedBytes > maxBodyBytes) return null;
    if (!body.byteLength) continue;
    const bytes = gzipSync(body, { level: 9 }).byteLength;
    pageGzip += bytes;
    byType[request.resourceType()] = (byType[request.resourceType()] ?? 0) + bytes;
    if (request.resourceType() === 'script') jsGzip += bytes;
  }
  return pageGzip > 0 && jsGzip > 0 ? { pageGzip, jsGzip, byType } : null;
}

export async function measureColdPage(
  page: Page,
  url: string,
  ready: () => Promise<void>,
  interact: () => Promise<void>,
  proxyResponses?: ProxyResponses,
): Promise<CwvSample> {
  const sample = emptyCwvSample();
  const requests = new Set<Request>();
  const settled = new Set<Request>();
  let overflow = false;
  const track = (request: Request) => {
    if (!/^https?:/.test(request.url())) return;
    if (requests.size >= maxRequests) overflow = true;
    else requests.add(request);
  };
  const settle = (request: Request) => {
    if (requests.has(request)) settled.add(request);
  };
  const stop = () => {
    page.off('request', track);
    page.off('requestfinished', settle);
    page.off('requestfailed', settle);
  };

  try {
    // Inject the test-only browser build without making another page request.
    const iife = new URL('./web-vitals.iife.js', import.meta.resolve('web-vitals'));
    await page.addInitScript({ content: `${readFileSync(iife, 'utf8')}\n(${installVitals.toString()})(webVitals);` });
    page.on('request', track);
    page.on('requestfinished', settle);
    page.on('requestfailed', settle);
    const response = await page.goto(url, { waitUntil: 'load', timeout: 15_000 });
    if (response?.status() !== 200 || page.url() !== url || response.request().redirectedFrom()) return sample;

    sample.stage = 'load';
    await ready();
    const idle = await page.waitForLoadState('networkidle', { timeout: 8_000 }).then(() => true, () => false);
    stop();
    sample.stage = 'interaction';
    try {
      await interact();
      // Use a fixed post-input observation window for layout shifts.
      await page.waitForTimeout(1_000);
      if (page.url() !== url) return sample;
      sample.stage = 'vitals';
    } catch {
      if (page.url() === url && await page.locator(interactiveControl).count() === 0) {
        sample.stage = 'no interactive control';
      }
    }
    if (page.url() !== url) return sample;
    const vitals = await page.evaluate(() => window.nntuneLabVitals);
    for (const metric of ['LCP', 'INP', 'CLS'] as const) {
      const value = vitals?.[metric];
      if (typeof value === 'number' && Number.isFinite(value) && value >= 0) sample[metric] = value;
    }
    if (sample.stage === 'vitals' && sample.INP === null) {
      // Event Timing reports after paint and web-vitals processes it when idle.
      // Give INP extra time without extending the layout-shift window.
      const reported = await page.waitForFunction(() => {
        const inp = window.nntuneLabVitals?.INP;
        return typeof inp === 'number' && Number.isFinite(inp) && inp >= 0 ? { inp } : null;
      }, undefined, { timeout: 2_000 }).catch(() => null);
      sample.INP = (await reported?.jsonValue())?.inp ?? null;
      await reported?.dispose();
      if (sample.INP === null) sample.stage = 'INP not recorded';
    }
    // Read bodies and compress after observing timings. Require every startup
    // request to have settled and a complete body for every counted response.
    if (sample.stage === 'vitals' && sample.LCP !== null && sample.CLS !== null) sample.stage = 'weight';
    if (idle && !overflow && requests.size === settled.size) {
      const weight = await gzipWeight([...settled], new URL(url), proxyResponses);
      if (weight) {
        Object.assign(sample, weight);
        if (sample.stage === 'weight') sample.stage = 'complete';
      }
    }
  } catch {
    // Playwright errors can include URLs or page contents. The report carries
    // only the fixed stage and numeric values already captured.
  } finally {
    stop();
  }
  return sample;
}
