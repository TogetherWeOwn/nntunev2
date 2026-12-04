import { expect, test } from '@playwright/test';
import { gzipSync } from 'node:zlib';
import { cwvSampleResult, measureColdPage } from '../helpers/cwv.js';

test('CWV budgets reject missing, invalid and over-budget measurements', () => {
  const boundary = { stage: 'complete', pageGzip: 100_000, jsGzip: 60_000, LCP: 1_000, INP: 100, CLS: 0.02 } as const;
  expect(cwvSampleResult(boundary)).toBe('within targets');
  for (const sample of [
    { pageGzip: 100_001 }, { LCP: 1_001 }, { INP: 101 }, { CLS: 0.021 },
  ]) {
    expect(cwvSampleResult({ ...boundary, ...sample })).toBe('over target');
  }
  expect(cwvSampleResult({ ...boundary, pageGzip: 0 })).toBe('incomplete');
  expect(cwvSampleResult({ ...boundary, jsGzip: 100_001 })).toBe('incomplete');
  expect(cwvSampleResult({ ...boundary, INP: null })).toBe('incomplete');
  expect(cwvSampleResult({ ...boundary, CLS: Number.NaN })).toBe('incomplete');
  expect(cwvSampleResult({ ...boundary, stage: 'vitals' })).toBe('incomplete');
});

test('cold-load probe records gzip and real browser vitals', async ({ page }) => {
  const origin = 'http://cwv.test';
  const html = '<h1>Cold page</h1><button>Open</button><script src="/probe.js"></script>';
  const plans = '{"error":"unauthorized"}';
  const media = 'sample';
  const script = `fetch('/v1/plans');
  fetch('/audio', { headers: { Range: 'bytes=0-5' } });
  document.querySelector('button').onclick = () => {
    document.querySelector('button').textContent = 'Opened';
    const start = performance.now();
    while (performance.now() - start < 40) {}
  };`;
  await page.route(`${origin}/pricing`, (route) => route.fulfill({ contentType: 'text/html', body: html }));
  await page.route(`${origin}/probe.js`, (route) => route.fulfill({ contentType: 'text/javascript', body: script }));
  await page.route(`${origin}/v1/plans`, (route) => route.fulfill({ status: 401, body: plans }));
  await page.route(`${origin}/audio`, (route) => route.fulfill({
    status: 206, headers: { 'Content-Range': 'bytes 0-5/10' }, body: media,
  }));
  const sample = await measureColdPage(page, `${origin}/pricing`, async () => {
    await page.getByRole('heading', { name: 'Cold page' }).waitFor();
  }, async () => {
    await page.getByRole('button', { name: 'Open' }).click();
    await page.getByRole('button', { name: 'Opened' }).waitFor();
  });
  const gzip = (body: string) => gzipSync(body, { level: 9 }).byteLength;
  expect(sample).toMatchObject({ pageGzip: gzip(html) + gzip(script) + gzip(plans) + gzip(media), jsGzip: gzip(script) });
  expect(sample.LCP).toBeGreaterThan(0);
  expect(sample.INP).toBeGreaterThanOrEqual(32);
  expect(sample.CLS).toBe(0);
  expect(sample.stage).toBe('complete');
});
