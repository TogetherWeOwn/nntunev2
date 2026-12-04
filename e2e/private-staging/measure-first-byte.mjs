import { readFileSync } from 'node:fs';

const origin = 'https://staging.nntune.com';
const audio = readFileSync(new URL('../../fixtures/synthetic-flac/private-staging/tone-b.flac', import.meta.url));
const cookie = '__Host-nntune-session';

export function fixtureFrom(input) {
  const { track, email } = JSON.parse(input);
  if (!/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(track) ||
      !/^[a-z0-9][a-z0-9+_.-]{0,62}@example\.test$/.test(email)) {
    throw new Error('Invalid synthetic playback fixture');
  }
  return { track, email };
}

async function post(path, headers, body) {
  const response = await fetch(origin + path, {
    method: 'POST', redirect: 'error', signal: AbortSignal.timeout(10_000),
    headers: { ...headers, Origin: origin, 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  if (!response.ok) throw new Error('Synthetic session request was not confirmed');
  return response;
}

async function login(email, headers) {
  if (!process.env.QA_AUTH_TOKEN) throw new Error('Missing staging QA credential');
  await post('/v1/auth/magic/start', headers, { email });
  const code = await post('/api/test-codes', { ...headers, Authorization: `Bearer ${process.env.QA_AUTH_TOKEN}` }, { email });
  const { magic_token: token } = await code.json();
  const finish = await post('/v1/auth/magic/finish', headers, { token });
  const session = finish.headers.getSetCookie().map(value => value.split(';')[0])
    .find(value => value.startsWith(`${cookie}=`))?.slice(cookie.length + 1);
  if (!/^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]{43}$/.test(session)) throw new Error('Synthetic session was not issued');
  return session;
}

async function sample(browser, fixture, headers) {
  const started = Date.now();
  const prefix = `${origin}/v1/plays/media/${fixture.track}/`;
  const isMedia = url => url.startsWith(prefix);
  const context = await browser.newContext({ serviceWorkers: 'block' });
  try {
    await context.addCookies([{ name: cookie, value: fixture.session, url: origin, secure: true, httpOnly: true }]);
    const page = await context.newPage();
    page.setDefaultTimeout(12_000);
    const cdp = await context.newCDPSession(page);
    cdp.on('Fetch.requestPaused', async ({ requestId, request }) => {
      try {
        const values = new URL(request.url).origin === origin ? { ...request.headers, ...headers } : request.headers;
        await cdp.send('Fetch.continueRequest', {
          requestId, headers: Object.entries(values).map(([name, value]) => ({ name, value: String(value) })),
        });
      } catch {
        await cdp.send('Fetch.failRequest', { requestId, errorReason: 'Aborted' }).catch(() => {});
      }
    });
    await cdp.send('Fetch.enable', { patterns: [{ urlPattern: `${origin}/*`, requestStage: 'Request' }] });
    const transfers = new Map();
    cdp.on('Network.requestWillBeSent', ({ requestId, timestamp, request }) => {
      if (request.method === 'GET' && isMedia(request.url)) transfers.set(requestId, { start: timestamp });
    });
    cdp.on('Network.dataReceived', ({ requestId, dataLength, timestamp }) => {
      const transfer = transfers.get(requestId);
      if (transfer && dataLength > 0) transfer.first ??= timestamp;
    });
    await cdp.send('Network.enable');
    const navigation = await page.goto(`${origin}/library`, { waitUntil: 'domcontentloaded' });
    if (!navigation?.ok() || new URL(page.url()).origin !== origin) throw new Error('Synthetic library unavailable');
    await page.locator('html[data-hydrated]').waitFor({ state: 'attached' });
    await page.getByRole('button', { name: 'Refresh', exact: true }).click();
    await page.getByTestId('library-item').and(page.locator(`[data-id="${fixture.track}"]`))
      .locator('button.nt-library-row').click();
    await page.locator(`[data-testid="queue-item"][aria-current="true"][data-track-id="${fixture.track}"]`)
      .waitFor({ state: 'attached' });
    const player = page.getByRole('region', { name: 'Player', exact: true });
    const [response] = await Promise.all([
      page.waitForResponse(reply => isMedia(reply.url()) && reply.request().method() === 'GET'),
      player.getByRole('button', { name: 'Play', exact: true }).click(),
    ]);
    const range = response.headers()['content-range'];
    const requested = await response.request().headerValue('range');
    const trace = response.headers()['x-trace-id'];
    const match = /^bytes 0-(\d+)\/(\d+)$/.exec(range ?? '');
    const end = match ? Number(match[1]) + 1 : 0;
    if (response.status() !== 206 || Number(match?.[2]) !== audio.length || end < 1 || end > audio.length ||
        !/^bytes=0-\d*$/.test(requested ?? '') || !/^[0-9a-f]{32}$/.test(trace ?? '') ||
        !(await response.body()).equals(audio.subarray(0, end))) {
      throw new Error('Synthetic range response did not match');
    }
    const timing = await page.evaluate(url => {
      const entries = performance.getEntriesByName(url, 'resource');
      return entries.length === 1 ? entries[0].responseStart - entries[0].startTime : NaN;
    }, response.url());
    const [transfer] = transfers.values();
    const firstByte = (transfer?.first - transfer?.start) * 1000;
    if (transfers.size !== 1 || ![timing, firstByte].every(value => Number.isFinite(value) && value > 0)) {
      throw new Error('Synthetic first-byte timing unavailable');
    }
    return { trace, started, range: `${requested} ${range}`, timing, firstByte };
  } finally {
    await context.close();
  }
}

export async function measureBoth(input, switchStream, headers) {
  const fixture = fixtureFrom(input);
  const { chromium } = await import('@playwright/test');
  const browser = await chromium.launch();
  try {
    fixture.session = await login(fixture.email, headers);
    const serial = [];
    for (let i = 0; i < 30; i++) serial.push(await sample(browser, fixture, headers));
    await switchStream();
    const pipelined = [];
    for (let i = 0; i < 30; i++) pipelined.push(await sample(browser, fixture, headers));
    return { serial, pipelined };
  } finally {
    try {
      if (fixture.session) await post('/v1/session/logout', { ...headers, Cookie: `${cookie}=${fixture.session}` }, {});
    } finally {
      await browser.close();
    }
  }
}
