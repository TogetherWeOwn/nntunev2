import { expect, test } from '@playwright/test';
import { gzipSync } from 'node:zlib';
import { measureColdPage } from '../helpers/cwv.js';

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
