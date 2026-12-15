// Storage-armed parts of the signed-in preview proof (walk.mjs). Check 1: a phone song request is fulfilled from the
// CC0 tone source and plays. Check 2: an album that source lacks is uploaded by the owner (wrong edition refused,
// interrupted upload recovered, repeat changes nothing) and the one original request completes, then plays.
// Served bytes are hashed against their files; timings and evidence print as plain console lines.

import { mbid } from './catalogue-ids.mjs';
import { sha256, singleTones, smallHours, tone } from './tagged-flac.mjs';

const LOW_TIDE = mbid('recording', 'low-tide');
const LOW_TIDE_EDIT = mbid('recording', 'low-tide-edit');
const SINGLE = mbid('group', 'low-tide-single');
// The source tick runs every 5 minutes and may need a second pass to pull and ingest a release.
const WAIT_MS = 12 * 60_000;
const POLL_MS = 10_000;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const seconds = (ms) => `${Math.round(ms / 100) / 10}s`;
const first = (error) => (error instanceof Error ? error.message.split('\n')[0] : 'unknown');

export const armed = () => (process.env.PREVIEW_STORAGE ?? '').startsWith('armed');

function stepper(check, shot) {
  return async (name, run) => {
    try {
      return await run();
    } catch (error) {
      console.log(`step-failed ${name}: ${first(error)}`);
      check(`${name}-step`, false);
      await shot(`${name}-failed`).catch(() => {});
      return undefined;
    }
  };
}

// Both requests go in together, so one source tick sees both and the walk spends the wait on its other steps.
export async function requestMusic({ tester, origin, check, shot, h }) {
  const step = stepper(check, (name) => shot(name, tester));
  const small = smallHours();
  const submit = async (label, button) => {
    const reply = tester.waitForResponse((r) => new URL(r.url()).pathname === '/v1/track-requests' && r.request().method() === 'POST');
    const started = Date.now();
    await button.click();
    const response = await reply;
    const body = await response.json().catch(() => null);
    console.log(`ack-ms ${label} ${Date.now() - started} http-${response.status()}`);
    return { id: body?.id, status: response.status(), at: Date.now() };
  };
  const asked = {};
  await step('storage-phone-song-request', async () => {
    await tester.setViewportSize(h.PHONE);
    await h.open(tester, origin, `/track/${LOW_TIDE_EDIT}`);
    const button = tester.getByRole('main').getByRole('button', { name: /^Request (Low Tide Edit|this)$/ }).first();
    await button.waitFor();
    asked.song = await submit('phone-song-low-tide-edit', button);
    check('storage-phone-song-request-created', asked.song.status === 201 && typeof asked.song.id === 'string');
    await shot('storage-phone-song-requested', tester);
  });
  await step('storage-desktop-album-request', async () => {
    await tester.setViewportSize(h.DESKTOP);
    await h.open(tester, origin, `/album/${small.group}`);
    const button = tester.getByRole('button', { name: /^Request Small Hours/ }).first();
    await button.waitFor();
    asked.album = await submit('desktop-album-small-hours', button);
    check('storage-desktop-album-request-created', asked.album.status === 201 && typeof asked.album.id === 'string');
    await shot('storage-desktop-album-requested', tester);
  });
  return asked;
}

// What the member hears and what the server sends: a full body and one range, hashed in the page.
async function served(page, trackId) {
  return page.evaluate(async (track) => {
    const binding = (await (await fetch('/v1/me/likes/session', { credentials: 'include' })).json().catch(() => ({})))?.session_binding;
    const sessionId = crypto.randomUUID();
    const grant = await fetch('/v1/plays', {
      method: 'POST', credentials: 'include',
      headers: { 'content-type': 'application/json', 'x-nntune-session-binding': binding ?? '', 'x-nntune-browser-playback': '1' },
      body: JSON.stringify({ session_id: sessionId, track_id: track, takeover: true }),
    });
    const issued = await grant.json().catch(() => null);
    const playId = issued?.playId ?? issued?.play_id;
    if (!grant.ok || typeof playId !== 'string') return { grant: grant.status, code: issued?.code ?? issued?.error ?? null };
    const url = `/v1/plays/media/${track}/${sessionId}/${playId}`;
    const hex = async (buffer) => [...new Uint8Array(await crypto.subtle.digest('SHA-256', buffer))].map((b) => b.toString(16).padStart(2, '0')).join('');
    const whole = await fetch(url, { credentials: 'include' });
    const body = await whole.arrayBuffer();
    const range = await fetch(url, { credentials: 'include', headers: { range: 'bytes=1000-4999' } });
    const slice = await range.arrayBuffer();
    return {
      grant: grant.status, status: whole.status, bytes: body.byteLength, sha256: await hex(body), type: whole.headers.get('content-type'),
      rangeStatus: range.status, rangeBytes: slice.byteLength, rangeSha256: await hex(slice),
    };
  }, trackId);
}

function matches(result, expected) {
  return result?.status === 200 && result.bytes === expected.length && result.sha256 === sha256(expected)
    && (result.rangeStatus === 206 || result.rangeStatus === 200)
    && result.rangeSha256 === sha256(expected.subarray(1000, 5000));
}

// Click Play on a page as a member would, hear it start, then seek forward and hear it continue.
async function listen(page, origin, path, name, label, { h, check, shot }, since) {
  await h.open(page, origin, path);
  const searches = [];
  const noteSearch = (request) => { if (new URL(request.url()).pathname.startsWith('/v1/search')) searches.push(request.url()); };
  page.on('request', noteSearch);
  try {
    const button = page.getByRole('button', { name: new RegExp(`^Play ${name}$`) }).first();
    await button.waitFor({ timeout: 30_000 });
    const grant = page.waitForRequest((r) => new URL(r.url()).pathname === '/v1/plays' && r.method() === 'POST');
    const clicked = Date.now();
    await button.click();
    const trackId = (await grant).postDataJSON()?.track_id;
    await page.waitForFunction(() => { const audio = document.querySelector('audio'); return Boolean(audio) && !audio.paused && audio.currentTime > 0.5; }, null, { timeout: 60_000 });
    const heard = Date.now();
    console.log(`timing click-to-audio ${label} ${heard - clicked}ms${since ? `, completion-to-playback ${seconds(heard - since)}` : ''}`);
    check(`${label}-audio-plays`, true);
    // The seek slider first, as a listener would drag it; the player's jump button if the slider is not on this screen.
    const slider = page.getByTestId('player-seek').first();
    let sought = false;
    if (await slider.count()) {
      await slider.evaluate((el) => {
        const low = Number(el.min || 0);
        const high = Number(el.max);
        if (Number.isFinite(high)) el.value = String(low + (high - low) * 0.6);
        el.dispatchEvent(new Event('input', { bubbles: true }));
        el.dispatchEvent(new Event('change', { bubbles: true }));
      });
      sought = await page.waitForFunction(() => { const audio = document.querySelector('audio'); return audio.duration > 0 && audio.currentTime >= audio.duration * 0.45; }, null, { timeout: 20_000 }).then(() => true, () => false);
    }
    const forward = page.getByTestId('player-seek-forward').first();
    if (!sought && await forward.count()) {
      const before = await page.evaluate(() => document.querySelector('audio').currentTime);
      await forward.dispatchEvent('click');
      sought = await page.waitForFunction((from) => document.querySelector('audio').currentTime >= from + 8, before, { timeout: 20_000 }).then(() => true, () => false);
    }
    check(`${label}-seek-continues`, sought);
    await shot(`${label}-playing`, page);
    return { trackId, searches: searches.length };
  } finally {
    page.off('request', noteSearch);
  }
}

export async function proveStorage({ owner, tester, origin, check, shot, h, asked, setProbe }) {
  const step = stepper(check, (name) => shot(name, tester));
  const small = smallHours();
  const tones = singleTones();
  const ctx = { h, check, shot };
  const rows = async () => (await h.api(tester, 'GET', '/v1/me/track-requests')).json?.requests ?? [];
  const waitFor = async (what, id, since, done) => {
    let last = '';
    while (Date.now() - since < WAIT_MS) {
      const row = (await rows()).find((one) => one.id === id);
      const now = `${row?.status ?? 'missing'}/${row?.fulfilment?.state ?? '-'}${row?.fulfilment?.reason ? `:${row.fulfilment.reason}` : ''}`;
      if (now !== last) console.log(`request-progress ${what} ${now} +${seconds(Date.now() - since)}`);
      last = now;
      if (row && done(row)) return { row, at: Date.now() };
      await sleep(POLL_MS);
    }
    return null;
  };
  const playable = (row) => row.fulfilment?.state === 'playable' || row.status === 'fulfilled';
  const waiting = (row) => ['failed', 'needs_review'].includes(row.fulfilment?.state);
  console.log(`storage evidence: ${process.env.PREVIEW_STORAGE_EVIDENCE ?? 'none'}`);

  // Check 1: the song request is fulfilled by the tone source and the whole confirmed release plays.
  let song;
  await step('check-1-song-request-fulfilled', async () => {
    song = await waitFor('phone-song', asked.song.id, asked.song.at, playable);
    check('check-1-song-request-fulfilled', Boolean(song));
    if (!song) throw new Error('the song request never became playable');
    console.log(`timing request-to-complete phone-song ${seconds(song.at - asked.song.at)}`);
  });
  let edit;
  await step('check-1-desktop-playback', async () => {
    edit = await listen(tester, origin, `/track/${LOW_TIDE_EDIT}`, 'Low Tide Edit', 'check-1-desktop', ctx, song?.at);
    setProbe(edit.trackId);
  });
  await step('check-1-served-bytes', async () => {
    const result = await served(tester, edit.trackId);
    console.log(`served low-tide-edit status ${result.status} bytes ${result.bytes} sha256 ${result.sha256} range ${result.rangeStatus} ${result.rangeBytes} type ${result.type}`);
    console.log(`source low-tide-edit sha256 ${tones.edit}`);
    check('check-1-served-hash-matches-source', matches(result, tone('tone-b.flac')));
  });

  await step('check-1-release-published', async () => {
    await tester.setViewportSize(h.DESKTOP);
    await h.open(tester, origin, `/album/${SINGLE}`);
    const album = await tester.getByRole('button', { name: /^Play Low Tide$/ }).first().waitFor({ timeout: 20_000 }).then(() => true, () => false);
    await h.open(tester, origin, `/track/${LOW_TIDE}`);
    const other = await tester.getByRole('button', { name: /^Play Low Tide$/ }).first().waitFor({ timeout: 20_000 }).then(() => true, () => false);
    check('check-1-whole-release-playable', album && other);
    await shot('check-1-release-playable', tester);
  });

  // Check 2: the album request waits, the owner uploads it, and the same request completes once.
  let delayed;
  await step('check-2-album-request-delayed', async () => {
    delayed = await waitFor('desktop-album', asked.album.id, asked.album.at, (row) => waiting(row) || playable(row));
    check('check-2-album-request-delayed', Boolean(delayed) && waiting(delayed.row));
    const before = (await rows()).filter((one) => one.kind === 'release' && one.title === small.title);
    check('check-2-one-album-request-before-upload', before.length === 1 && before[0].id === asked.album.id);
    await shot('check-2-album-waiting', tester);
  });

  const uploads = [];
  const completions = [];
  owner.on('response', async (response) => {
    const { pathname } = new URL(response.url());
    if (!pathname.startsWith('/v1/admin/albums/')) return;
    const method = response.request().method();
    if (method === 'PUT') uploads.push(response.status());
    if (method === 'POST') completions.push({ status: response.status(), body: await response.json().catch(() => null) });
  });
  const section = owner.locator('section[aria-labelledby="album-heading"]');
  const idle = () => owner.waitForFunction(() => ![...document.querySelectorAll('section[aria-labelledby="album-heading"] button')].some((b) => b.getAttribute('aria-disabled') === 'true'));
  const submitUpload = async (files) => {
    await section.getByLabel('Release MusicBrainz ID').fill(small.release);
    await section.getByLabel('FLAC files').setInputFiles(files.map(({ name, mimeType, buffer }) => ({ name, mimeType, buffer })));
    await section.getByRole('button', { name: /Upload album/ }).click();
    await idle();
    return section.getByRole('list', { name: 'Upload results' }).getByRole('listitem').allInnerTexts();
  };
  const finish = async () => {
    const seen = completions.length;
    await section.getByRole('button', { name: 'Complete album' }).click();
    await h.until(() => completions.length > seen, 60_000);
    await idle();
    return completions[seen];
  };
  const progress = () => section.getByRole('status').innerText();

  await step('check-2-owner-wrong-edition', async () => {
    await owner.setViewportSize(h.DESKTOP);
    await h.open(owner, origin, '/admin/track-requests');
    await section.getByRole('heading', { name: 'Upload an album' }).waitFor();
    const texts = await submitUpload([small.wrongEdition]);
    console.log(`upload wrong-edition: http ${uploads.at(-1)} "${texts[0] ?? ''}"`);
    check('check-2-wrong-edition-rejected', uploads.at(-1) === 409 && /different edition/.test(texts[0] ?? ''));
    await shot('check-2-owner-wrong-edition', owner);
  });
  await step('check-2-owner-interrupted-upload', async () => {
    let attempts = 0;
    // The second file never reaches the server, as if the owner's connection dropped mid-album.
    await owner.route('**/v1/admin/albums/*/tracks', (route) => {
      attempts += 1;
      return attempts === 2 ? route.abort('connectionreset') : route.fallback();
    });
    const texts = await submitUpload(small.files);
    console.log(`upload interrupted: ${texts.map((text) => `"${text}"`).join(' | ')}`);
    check('check-2-interrupted-upload-partial', /held/.test(texts[0] ?? '') && !/held/.test(texts[1] ?? ''));
    await owner.unroute('**/v1/admin/albums/*/tracks');
    const early = (await rows()).find((one) => one.id === asked.album.id);
    check('check-2-no-completion-before-all-held', Boolean(early) && !playable(early));
  });
  await step('check-2-owner-recovery', async () => {
    const texts = await submitUpload(small.files);
    check('check-2-recovered-all-held', texts.length === 2 && texts.every((text) => /held/.test(text)) && /All 2 files are held/.test(await progress()));
    const again = await submitUpload(small.files);
    check('check-2-repeat-upload-changes-nothing', again.length === 2 && again.every((text) => /held/.test(text)));
    await shot('check-2-owner-all-held', owner);
  });
  let completedAt;
  await step('check-2-owner-completion', async () => {
    const clicked = Date.now();
    const done = await finish();
    completedAt = Date.now();
    console.log(`complete: http ${done?.status} body ${JSON.stringify(done?.body)}`);
    const repeat = await finish();
    console.log(`complete again: http ${repeat?.status} body ${JSON.stringify(repeat?.body)}`);
    const times = [done, repeat].flatMap((one) => (Array.isArray(one?.body?.completed) ? one.body.completed : [])).filter((id) => id === asked.album.id);
    check('check-2-original-request-completed-once', done?.status === 200 && done.body.completed?.includes(asked.album.id) && times.length === 1);
    console.log(`timing complete-click-to-response ${completedAt - clicked}ms`);
    await shot('check-2-owner-completed', owner);
  });
  let album;
  await step('check-2-request-completed-on-original-id', async () => {
    album = await waitFor('desktop-album', asked.album.id, Date.now() - 30_000, playable);
    const mine = (await rows()).filter((one) => one.kind === 'release' && one.title === small.title);
    check('check-2-same-request-id-playable', Boolean(album) && mine.length === 1 && mine[0].id === asked.album.id);
    if (album && completedAt) console.log(`timing complete-to-listener-sees-available ${seconds(album.at - completedAt)}`);
  });

  // Phone playback from the request list, with no new search.
  let phone;
  await step('check-2-phone-playback', async () => {
    await tester.setViewportSize(h.PHONE);
    await h.open(tester, origin, '/requests');
    const row = tester.getByRole('row', { name: /Small Hours/ }).first();
    await row.waitFor();
    check('check-2-requests-page-says-available', /Available/.test(await row.innerText()));
    await shot('check-2-phone-requests', tester);
    phone = await listen(tester, origin, `/album/${small.group}`, 'Small Hours', 'check-2-phone', ctx, album?.at);
    check('check-2-phone-playback-without-new-search', phone.searches === 0);
  });
  await step('check-2-served-bytes', async () => {
    const result = await served(tester, phone.trackId);
    console.log(`served small-hours-1 status ${result.status} bytes ${result.bytes} sha256 ${result.sha256} range ${result.rangeStatus} ${result.rangeBytes}`);
    console.log(`uploaded small-hours-1 sha256 ${small.files[0].sha256}`);
    check('check-2-served-hash-matches-upload', matches(result, small.files[0].buffer));
  });
  await step('check-2-desktop-playback', async () => {
    await tester.setViewportSize(h.DESKTOP);
    await listen(tester, origin, `/album/${small.group}`, 'Small Hours', 'check-2-desktop', ctx, album?.at);
  });
  await step('check-2-earlier-track-still-plays', async () => {
    const again = await served(tester, edit.trackId);
    check('check-2-earlier-track-still-plays', matches(again, tone('tone-b.flac')));
  });

  // Usage and charges for the tester, from the owner's own view of the plan.
  await step('check-2-usage-and-zero-charges', async () => {
    let row;
    await h.until(async () => {
      row = (await h.plans(owner))?.assignments?.find((one) => one.email === asked.testerEmail);
      return row?.streamSecondsMonth > 0;
    }, 120_000);
    console.log(`usage tester: stream seconds ${row?.streamSecondsMonth}, requests ${row?.requestsMonth}, price cents ${row?.priceCents}`);
    check('check-2-usage-recorded', row?.streamSecondsMonth > 0);
    check('check-2-zero-charges', row?.priceCents === 0);
  });
}
