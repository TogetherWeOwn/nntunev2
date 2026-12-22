import { expect, test, type Request } from '@playwright/test';
import { readFileSync } from 'node:fs';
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
  expect(sample.byType).toMatchObject({ document: gzip(html), script: gzip(script) });
  expect(sample.LCP).toBeGreaterThan(0);
  expect(sample.INP).toBeGreaterThanOrEqual(32);
  expect(sample.CLS).toBe(0);
  expect(sample.stage).toBe('complete');
});

test('demo probe counts expected artwork errors and canceled audio and records a quick keypress', async ({ page }) => {
  const origin = 'http://cwv.test';
  const url = `${origin}/demo/player`;
  const html = '<h1>Player</h1><input aria-label="Queue name"><img src="/api/demo/missing-artwork.jpg">' +
    '<img src="/api/demo/fallback-artwork.jpg"><audio preload="metadata" src="/api/demo/audio"></audio>' +
    '<script src="/probe.js"></script>';
  const script = 'document.title = "Player";';
  const missingArtwork = 'Artwork not found';
  const audio = readFileSync(new URL('../../fixtures/synthetic-audio/player-seek/seek-fixture.wav', import.meta.url));
  const proxyResponses = new WeakMap<Request, { status: () => number; body: () => Promise<Buffer> }>();
  const canceledAudio: string[] = [];
  page.on('requestfailed', (request) => {
    if (request.url() === `${origin}/api/demo/audio`) canceledAudio.push(request.failure()?.errorText ?? '');
  });
  await page.route(url, (route) => route.fulfill({ contentType: 'text/html', body: html }));
  await page.route(`${origin}/probe.js`, (route) => route.fulfill({ contentType: 'text/javascript', body: script }));
  await page.route(`${origin}/api/demo/*-artwork.jpg`, (route) => route.fulfill({ status: 404, body: missingArtwork }));
  await page.route(`${origin}/api/demo/audio`, async (route) => {
    proxyResponses.set(route.request(), { status: () => 206, body: async () => audio });
    await route.fulfill({
      status: 206,
      contentType: 'audio/wav',
      headers: { 'Content-Range': `bytes 0-${audio.byteLength - 1}/${audio.byteLength}` },
      body: audio,
    });
  });
  const input = page.getByRole('textbox', { name: 'Queue name' });
  const sample = await measureColdPage(page, url, async () => {
    await input.waitFor();
  }, async () => {
    await input.press('a');
    await expect(input).toHaveValue('a');
  }, proxyResponses);
  expect(canceledAudio).toEqual(['net::ERR_ABORTED']);
  const gzip = (body: string | Buffer) => gzipSync(body, { level: 9 }).byteLength;
  expect(sample).toMatchObject({
    pageGzip: gzip(html) + gzip(script) + 2 * gzip(missingArtwork) + gzip(audio),
    jsGzip: gzip(script),
    INP: expect.any(Number),
    stage: 'complete',
  });
});

test('cold-load probe explains a page without interactive controls and keeps its weight', async ({ page }) => {
  const url = 'http://cwv.test/static';
  await page.route(url, (route) => route.fulfill({
    contentType: 'text/html',
    body: '<h1 tabindex="-1">Static page</h1><button disabled>Open</button><script src="/probe.js"></script>',
  }));
  await page.route('http://cwv.test/probe.js', (route) => route.fulfill({
    contentType: 'text/javascript', body: 'document.title = "Static";',
  }));
  const sample = await measureColdPage(page, url, async () => {
    await page.getByRole('heading', { name: 'Static page' }).waitFor();
  }, async () => {
    await page.getByRole('button', { name: 'Open' }).click({ timeout: 250 });
  });
  expect(sample).toMatchObject({ stage: 'no interactive control', INP: null });
  expect(sample.pageGzip).toBeGreaterThan(0);
  expect(cwvSampleResult(sample)).toBe('incomplete');
});
