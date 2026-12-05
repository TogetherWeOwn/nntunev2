import type { Page, Request } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { gzipSync } from 'node:zlib';
import type { CLSMetric, INPMetric, LCPMetric } from 'web-vitals';

type Vitals = Partial<Record<'LCP' | 'INP' | 'CLS', number>>;
type Stage = 'account' | 'navigation' | 'load' | 'interaction' | 'weight' | 'vitals' | 'complete';

declare global {
  interface Window {
    nntuneLabVitals?: Vitals;
  }
}

const maxRequests = 256;
const maxBodyBytes = 16 * 1024 * 1024;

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
  };
}

type CwvSample = ReturnType<typeof emptyCwvSample>;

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

async function gzipWeight(requests: readonly Request[], pageUrl: string) {
  const { pathname, origin } = new URL(pageUrl);
  let pageGzip = 0;
  let jsGzip = 0;
  let decodedBytes = 0;
  for (const request of requests) {
    const response = await request.response();
    if (!response) return null;
    const status = response.status();
    if (request.redirectedTo() || [204, 205].includes(status)) continue;
    // Pricing renders a static mirror for signed-out visitors after this 401.
    const anonymousPlans = pathname === '/pricing' && status === 401 &&
      request.method() === 'GET' && request.url() === `${origin}/v1/plans`;
    // A media Range is a normal startup payload. Other unexpected failures
    // or cache validations cannot prove the normal cold-load weight.
    if (![200, 206].includes(status) && !anonymousPlans) return null;
    if ((await request.sizes()).responseBodySize > maxBodyBytes) return null;
    const body = await response.body();
    decodedBytes += body.byteLength;
    if (decodedBytes > maxBodyBytes) return null;
    if (!body.byteLength) continue;
    const bytes = gzipSync(body, { level: 9 }).byteLength;
    pageGzip += bytes;
    if (request.resourceType() === 'script') jsGzip += bytes;
  }
  return pageGzip > 0 && jsGzip > 0 ? { pageGzip, jsGzip } : null;
}

export async function measureColdPage(
  page: Page,
  url: string,
  ready: () => Promise<void>,
  interact: () => Promise<void>,
): Promise<CwvSample> {
  const sample = emptyCwvSample();
  const requests = new Set<Request>();
  const finished = new Set<Request>();
  let overflow = false;
  const track = (request: Request) => {
    if (!/^https?:/.test(request.url())) return;
    if (requests.size >= maxRequests) overflow = true;
    else requests.add(request);
  };
  const finish = (request: Request) => {
    if (requests.has(request)) finished.add(request);
  };
  const stop = () => {
    page.off('request', track);
    page.off('requestfinished', finish);
  };

  try {
    // Inject the test-only browser build without making another page request.
    const iife = new URL('./web-vitals.iife.js', import.meta.resolve('web-vitals'));
    await page.addInitScript({ content: `${readFileSync(iife, 'utf8')}\n(${installVitals.toString()})(webVitals);` });
    page.on('request', track);
    page.on('requestfinished', finish);
    const response = await page.goto(url, { waitUntil: 'load', timeout: 15_000 });
    if (response?.status() !== 200 || page.url() !== url || response.request().redirectedFrom()) return sample;

    sample.stage = 'load';
    await ready();
    const idle = await page.waitForLoadState('networkidle', { timeout: 8_000 }).then(() => true, () => false);
    stop();
    sample.stage = 'interaction';
    await interact();
    // Use a fixed post-input observation window so late layout shifts count
    // consistently and Event Timing can publish the input's next paint.
    await page.waitForTimeout(1_000);
    if (page.url() !== url) return sample;
    const vitals = await page.evaluate(() => window.nntuneLabVitals);
    for (const metric of ['LCP', 'INP', 'CLS'] as const) {
      const value = vitals?.[metric];
      if (typeof value === 'number' && Number.isFinite(value) && value >= 0) sample[metric] = value;
    }
    // Do the body reads and compression after observing timings. An unfinished
    // or failed request leaves weight unavailable, never a partial sum.
    sample.stage = 'weight';
    if (idle && !overflow && requests.size === finished.size) {
      const weight = await gzipWeight([...finished], url);
      if (weight) {
        Object.assign(sample, weight);
        sample.stage = [sample.LCP, sample.INP, sample.CLS].includes(null) ? 'vitals' : 'complete';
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
