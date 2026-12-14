import { createHash } from 'node:crypto';

// Preview proof for finding and requesting missing music. The preview catalogue is never playable, so every
// song shows Request. Previews leave track requests switched off, so only the two request-service calls behind
// the button are answered here; the page, its catalogue, session and settings are the preview's own.
// Times are from click to the acknowledgement the member sees, printed as `ack-ms <surface> <ms> <outcome>`.

// Mirrors .github/scripts/site_catalogue.py: uuid5 ids under a fixed namespace.
const NAMESPACE = Buffer.from('6a1b0b1e5e7a4c1d8b1a0f1e7e5a0001', 'hex');
function mbid(...parts) {
  const hash = createHash('sha1').update(NAMESPACE).update(parts.join(':')).digest();
  hash[6] = (hash[6] & 0x0f) | 0x50;
  hash[8] = (hash[8] & 0x3f) | 0x80;
  const hex = hash.subarray(0, 16).toString('hex');
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

const DAWN = mbid('recording', 'dawn');
const EMBER = mbid('recording', 'ember');
const DAWN_RELEASES = ['first-light-1', 'first-light-1-eu', 'first-light-deluxe', 'first-light-1-ec', 'first-light-1-pa', 'second-tide-1'].map((key) => mbid('release', key));
const SECOND_TIDE = mbid('group', 'second-tide');
const SECOND_TIDE_RELEASE = mbid('release', 'second-tide-1');
const BINDING = `${'a'.repeat(42)}A`;

export default async function requestSurfaces({ page, origin, shot, check }) {
  page.setDefaultTimeout(10_000);
  const sent = [];
  // One surface at a time: a surface that breaks records its failure and a screenshot, and the walk goes on.
  const step = async (name, run) => {
    try {
      await run();
    } catch (error) {
      console.log(`step-failed ${name}: ${error instanceof Error ? error.message.split('\n')[0] : 'unknown'}`);
      check(`${name}-step`, false);
      await shot(`${name}-failed`).catch(() => {});
    }
  };
  await page.route('**/v1/me/track-requests', (route) => route.fulfill({ json: {
    eligible: true, quota: { limit: 5, used: 0, remaining: 5, resets_at: 1893456000 }, requests: [], session_binding: BINDING
  } }));
  await page.route('**/v1/track-requests', (route) => {
    const body = route.request().postDataJSON();
    sent.push(body);
    return route.fulfill({ status: 201, json: {
      id: 'previewrequest0001', outcome: 'created', kind: body.kind, mbid: body.mbid, release_mbid: body.release_mbid ?? null,
      title: 'Dawn', artist_name: 'Preview Quartet'
    } });
  });
  const main = page.getByRole('main');
  const releaseOf = async (scope) => {
    const href = await scope.getByRole('link', { name: /^(First Light|Second Tide)/ }).first().getAttribute('href').catch(() => null);
    return href?.match(/\/album\/([0-9a-f-]{36})$/)?.[1] ?? null;
  };

  // Click Request for Dawn and wait for what the member sees; returns the body the request service got.
  const request = async (surface, scope, expectedRelease) => {
    const before = sent.length;
    const button = scope.getByRole('button', { name: /^Request (Dawn|this)$/ }).first();
    await button.waitFor();
    const started = Date.now();
    await button.click();
    const done = scope.getByRole('status').filter({ hasText: 'Requested' }).or(scope.getByRole('alert')).first();
    const seen = await done.waitFor().then(() => true, () => false);
    const ms = Date.now() - started;
    const ok = seen && ((await done.textContent())?.includes('Requested') ?? false);
    console.log(`ack-ms ${surface} ${ms} ${ok ? 'requested' : seen ? 'not-sent' : 'no-acknowledgement'}`);
    const body = sent[before];
    check(`${surface}-request-acknowledged`, ok);
    check(`${surface}-sends-recording-and-release`, sent.length === before + 1 && body?.kind === 'recording' && body.mbid === DAWN
      && typeof body.release_mbid === 'string' && DAWN_RELEASES.includes(body.release_mbid)
      && (expectedRelease === undefined || body.release_mbid === expectedRelease));
    await shot(`${surface}-request`);
  };

  // Settings on, the default: every surface offers Request instead of Play.
  await step('search', async () => {
    await page.goto(`${origin}/search?q=Dawn&type=songs`);
    const songs = main.getByRole('list', { name: 'Songs' });
    const dawnRow = songs.getByRole('listitem').filter({ hasText: 'Dawn' }).first();
    await dawnRow.waitFor();
    check('search-row-has-no-play', await songs.getByRole('button', { name: /Play Dawn$/ }).count() === 0);
    await request('search', songs, await releaseOf(dawnRow) ?? undefined);
  });

  await step('album', async () => {
    await page.goto(`${origin}/album/${SECOND_TIDE}`);
    const tracks = main.getByRole('list', { name: 'Second Tide tracks' });
    await tracks.getByRole('listitem').first().waitFor();
    await request('album', tracks, SECOND_TIDE_RELEASE);
  });

  await step('song-page', async () => {
    await page.goto(`${origin}/track/${DAWN}`);
    await main.getByRole('heading', { level: 1, name: 'Dawn' }).waitFor();
    await request('song-page', main, await releaseOf(main) ?? undefined);
  });

  await step('share', async () => {
    await page.goto(`${origin}/s/track/${DAWN}`);
    await request('share', main);
  });

  const made = await page.evaluate(async (ids) => {
    const response = await fetch('/v1/me/playlists', {
      method: 'POST', credentials: 'include', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ name: 'Preview requests', track_mbids: ids })
    });
    return response.ok ? (await response.json()).id : null;
  }, [DAWN, EMBER]).catch(() => null);
  check('playlist-created', typeof made === 'string');
  if (typeof made === 'string') await step('playlist', async () => {
    await page.goto(`${origin}/playlist/${encodeURIComponent(made)}`);
    const rows = main.getByRole('list', { name: 'Preview requests tracks' });
    await rows.getByRole('listitem').first().waitFor();
    await request('playlist', rows, await releaseOf(rows.getByRole('listitem').filter({ hasText: 'Dawn' }).first()) ?? undefined);
  });

  // Settings off: songs we don't have are absent everywhere, direct links and saved lists included.
  let hidden = false;
  await step('settings', async () => {
    await page.goto(`${origin}/settings`);
    const toggle = page.getByRole('switch', { name: 'Show songs we don’t have yet' });
    await page.waitForFunction(() => !document.querySelector('#show-unavailable')?.hasAttribute('disabled'));
    if ((await toggle.getAttribute('aria-checked')) === 'true') await toggle.click();
    await page.waitForFunction(() => document.querySelector('#show-unavailable')?.getAttribute('aria-checked') === 'false');
    hidden = true;
    await shot('settings-hidden');
  });
  check('settings-hide-missing', hidden);
  if (!hidden) return;
  const noRequest = async (name) => {
    await page.waitForLoadState('networkidle', { timeout: 10_000 }).catch(() => {});
    check(`${name}-hidden-no-request`, await main.getByRole('button', { name: /^Request/ }).count() === 0);
    await shot(`${name}-hidden`);
  };
  await step('search-hidden', async () => {
    await page.goto(`${origin}/search?q=Dawn&type=songs`);
    await main.getByRole('status').first().waitFor();
    check('search-hidden-no-dawn', await main.getByRole('list', { name: 'Songs' }).getByText('Dawn', { exact: true }).count() === 0);
    await noRequest('search');
  });
  await step('album-hidden', async () => {
    await page.goto(`${origin}/album/${SECOND_TIDE}`);
    await main.getByRole('heading', { level: 1 }).waitFor();
    await noRequest('album');
  });
  await step('song-page-hidden', async () => {
    await page.goto(`${origin}/track/${DAWN}`);
    await main.getByRole('heading', { level: 1 }).waitFor();
    check('song-page-hidden-says-why', await main.getByRole('heading', { name: 'This song isn’t on NNTune yet' }).count() === 1);
    await noRequest('song-page');
  });
  await step('share-hidden', async () => {
    await page.goto(`${origin}/s/track/${DAWN}`);
    await main.getByRole('heading', { level: 1 }).waitFor();
    await main.getByText(/hide songs we don’t have|Request this/).first().waitFor().catch(() => {});
    await noRequest('share');
  });
  if (typeof made === 'string') await step('playlist-hidden', async () => {
    await page.goto(`${origin}/playlist/${encodeURIComponent(made)}`);
    await main.getByRole('heading', { level: 1, name: 'Preview requests' }).waitFor();
    check('playlist-hidden-no-dawn', await main.getByText('Dawn', { exact: true }).count() === 0);
    await noRequest('playlist');
  });
}
