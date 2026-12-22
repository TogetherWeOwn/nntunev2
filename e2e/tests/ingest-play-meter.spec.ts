import { test, expect, type APIRequestContext } from '@playwright/test';
import {
  API,
  TESTIDS,
  assertPlanLimitRefusal,
  extractLibraryItems,
  extractLimitCode,
  extractPlanMeta,
  extractRecordingMbids,
  extractUsageBytes,
  type NamedSecret,
} from '../helpers/contract.js';
import { assertNoAccessWall, readApiBody, stagingBaseUrl } from '../helpers/access.js';
import { observePlayback, playbackFailure } from '../helpers/playback.js';
import {
  mediaSessionFailure,
  type ExpectedTrack,
  type MediaSessionSnapshot,
} from '../helpers/media-session.js';
import {
  resumeFloorAfterSeek,
  seekProofFailure,
  seekViaPlayerUi,
  togglePlayViaPlayerUi,
} from '../helpers/player-ui.js';
import {
  accountHeaders,
  annotateSignupPath,
  apiGet,
  applyAccountToPage,
  requireApiAccount,
  submitPublicUiSignup,
  tryMintTestAccount,
  type TestAccount,
  waitForHydration,
} from '../helpers/accounts.js';
import {
  REAL_NZB_RAR_SKIP,
  realNzbActive,
  requireRealNzbFixture,
} from '../helpers/real-nzb-fixture.js';

test.skip(
  !process.env.STAGING_BASE_URL,
  'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.',
);

async function mintCappedAccount(
  request: APIRequestContext,
  baseURL: string,
  context: string,
): Promise<TestAccount> {
  let capped: TestAccount | null;
  try {
    capped = await tryMintTestAccount(request, baseURL, 'overlimit');
  } catch (error) {
    throw new Error(
      `[${context}] over-limit seam errored: ${(error as Error).message} — ` +
        'the metering card\'s POST /api/test-accounts {plan:"overlimit"} must be ' +
        'reachable; refusing to pass silently.',
    );
  }
  if (!capped) {
    throw new Error(
      `[${context}] over-limit seed seam unavailable (needs QA_AUTH_TOKEN + ` +
        'POST /api/test-accounts {plan:"overlimit"} from the metering card) — ' +
        'refusing to pass silently.',
    );
  }
  requireApiAccount(capped, context);
  return capped;
}

function cappedSecrets(capped: TestAccount): NamedSecret[] {
  const secrets: NamedSecret[] = [{ name: 'account email', value: capped.email }];
  if (capped.session) secrets.push({ name: 'account session', value: capped.session });
  return secrets;
}

const USER_NZB_RETIRED_SKIP =
  'user NZB ingest retired (TWO-1630); reseeds when admin ingest can seed a curated track on staging';

function userNzbIngestRetired(): boolean {
  return true;
}

test.describe.serial('ingest → play → meter → browser', () => {
  test.describe.configure({ timeout: 300_000 });

  let sharedAccount: TestAccount | null = null;

  test('NZB fixture ingests and appears in the library', async ({ page, request }, testInfo) => {
    const baseURL = stagingBaseUrl('skip', 'ingest');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    if (userNzbIngestRetired()) {
      test.skip(true, USER_NZB_RETIRED_SKIP);
      return;
    }
    if (realNzbActive()) {
      test.skip(true, REAL_NZB_RAR_SKIP);
      return;
    }
    const minted = await tryMintTestAccount(request, baseURL);
    annotateSignupPath(testInfo, minted);
    await applyAccountToPage(page, minted, baseURL);
    if (minted?.viaApi) {
      sharedAccount = minted;
      await page.goto(baseURL, { waitUntil: 'domcontentloaded', timeout: 30_000 });
    } else {
      sharedAccount = await submitPublicUiSignup(page, baseURL);
    }

    await page.goto(`${baseURL}/library/import`, {
      waitUntil: 'domcontentloaded',
      timeout: 30_000,
    });
    await waitForHydration(page, 'ingest');
    const fileInput = page.getByTestId(TESTIDS.importFile);
    await expect(fileInput, 'NZB import control missing').toBeAttached({ timeout: 15_000 });
    try {
      await fileInput.setInputFiles(requireRealNzbFixture());
    } catch {
      throw new Error(
        'NZB upload control rejected the staged fixture file (names only — ' +
          'path withheld from public artifacts).',
      );
    }
    const status = page.getByTestId(TESTIDS.importStatus);
    await expect(status, 'import gave no status').toBeVisible({ timeout: 60_000 });
    await expect(status, 'NZB ingest did not complete').toContainText(/complete|ready|done/i, {
      timeout: 240_000,
    });
    await page.goto(`${baseURL}/library/tracks`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
    await expect(
      page.getByTestId(TESTIDS.libraryItem).first(),
      'ingested track missing from library',
    ).toBeVisible({ timeout: 60_000 });
  });

  test('ingested library persists across reload without re-import', async ({ page, request }) => {
    const baseURL = stagingBaseUrl('skip', 'reload');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    if (userNzbIngestRetired()) {
      test.skip(true, USER_NZB_RETIRED_SKIP);
      return;
    }
    if (realNzbActive()) {
      test.skip(true, REAL_NZB_RAR_SKIP);
      return;
    }
    const account = sharedAccount ?? (await tryMintTestAccount(request, baseURL));
    requireApiAccount(account, 'reload');
    const headers = accountHeaders(account);
    const libraryUrl = `${baseURL}${API.library}`;
    const library = await apiGet(request, libraryUrl, headers, 'reload');
    const libraryBody = await readApiBody(library, libraryUrl, 'reload');
    expect(library.ok(), `library listing failed: HTTP ${library.status()}`).toBe(true);
    const items = extractLibraryItems(libraryBody);
    const trackId = items[0]?.id;
    expect(trackId, 'library is empty — ingest spec must run first').toBeTruthy();

    await applyAccountToPage(page, account, baseURL);
    await page.goto(`${baseURL}/library/tracks`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
    const libraryItems = page.getByTestId(TESTIDS.libraryItem);
    await expect(
      libraryItems.first(),
      'ingested track missing from library before reload',
    ).toBeVisible({ timeout: 60_000 });
    const before = await libraryItems.evaluateAll((els) =>
      els.map((el) => ({
        id: el.getAttribute('data-id'),
        text: (el.textContent ?? '').trim(),
      })),
    );
    const beforeEntry = before.find((entry) => entry.id === trackId);
    expect(
      beforeEntry,
      `ingested track ${trackId} missing from library before reload`,
    ).toBeTruthy();
    expect(
      beforeEntry?.text.length ?? 0,
      `ingested track ${trackId} has no visible title before reload`,
    ).toBeGreaterThan(0);

    await page.reload({ waitUntil: 'domcontentloaded', timeout: 30_000 });
    const reloadedItems = page.getByTestId(TESTIDS.libraryItem);
    await expect(
      reloadedItems.first(),
      `ingested track ${trackId} missing after reload without re-import`,
    ).toBeVisible({ timeout: 60_000 });
    const after = await reloadedItems.evaluateAll((els) =>
      els.map((el) => ({
        id: el.getAttribute('data-id'),
        text: (el.textContent ?? '').trim(),
      })),
    );
    const afterEntry = after.find((entry) => entry.id === trackId);
    expect(
      afterEntry,
      `ingested track ${trackId} missing after reload without re-import`,
    ).toBeTruthy();
    expect(
      afterEntry?.text,
      `ingested track ${trackId} text changed across reload`,
    ).toBe(beforeEntry?.text);
  });

  test('streaming answers byte Ranges with 206 + Content-Range', async ({ request }) => {
    const baseURL = stagingBaseUrl('skip', 'range');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    if (userNzbIngestRetired()) {
      test.skip(true, USER_NZB_RETIRED_SKIP);
      return;
    }
    const account = sharedAccount ?? (await tryMintTestAccount(request, baseURL));
    if (realNzbActive()) {
      test.skip(true, REAL_NZB_RAR_SKIP);
      return;
    }
    requireApiAccount(account, 'range');
    const headers = accountHeaders(account);
    const libraryUrl = `${baseURL}${API.library}`;
    const library = await apiGet(request, libraryUrl, headers, 'range');
    const libraryBody = await readApiBody(library, libraryUrl, 'range');
    expect(library.ok(), `library listing failed: HTTP ${library.status()}`).toBe(true);
    const items = extractLibraryItems(libraryBody);
    const trackId = items[0]?.id;
    expect(trackId, 'library is empty — ingest spec must run first').toBeTruthy();

    const probeHeaders = (
      status: number,
      responseHeaders: Record<string, string>,
      url: string,
    ): void =>
      assertNoAccessWall({ status, headers: responseHeaders, bodyText: '', url }, 'range');

    const head = await apiGet(
      request,
      `${baseURL}${API.stream(trackId as string)}`,
      { ...headers, Range: 'bytes=0-8' },
      'range',
    );
    probeHeaders(head.status(), head.headers(), `${baseURL}${API.stream(trackId as string)}`);
    expect(head.status(), 'first Range seek did not return 206').toBe(206);
    expect(head.headers()['content-range'] !== undefined).toBe(true);
    expect(Number(head.headers()['content-length'])).toBe(9);

    const seek = await apiGet(
      request,
      `${baseURL}${API.stream(trackId as string)}`,
      { ...headers, Range: 'bytes=9-17' },
      'range',
    );
    probeHeaders(seek.status(), seek.headers(), `${baseURL}${API.stream(trackId as string)}`);
    expect(seek.status(), 'mid-track Range seek did not return 206').toBe(206);
    expect((seek.headers()['content-range'] ?? '').startsWith('bytes 9-17/')).toBe(true);
  });

  test('usage meter increases after streaming and shows plan metadata', async ({
    page,
    request,
  }) => {
    const baseURL = stagingBaseUrl('skip', 'meter');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    if (userNzbIngestRetired()) {
      test.skip(true, USER_NZB_RETIRED_SKIP);
      return;
    }
    const account = sharedAccount ?? (await tryMintTestAccount(request, baseURL));
    if (realNzbActive()) {
      test.skip(true, REAL_NZB_RAR_SKIP);
      return;
    }
    requireApiAccount(account, 'meter');
    const headers = accountHeaders(account);
    const usageUrl = `${baseURL}${API.usage}`;
    const beforeRes = await apiGet(request, usageUrl, headers, 'meter');
    const beforeBody = await readApiBody(beforeRes, usageUrl, 'meter');
    expect(beforeRes.ok(), `usage read failed: HTTP ${beforeRes.status()}`).toBe(true);
    const before = extractUsageBytes(JSON.parse(beforeBody));

    const libraryUrl = `${baseURL}${API.library}`;
    const library = await apiGet(request, libraryUrl, headers, 'meter');
    const libraryBody = await readApiBody(library, libraryUrl, 'meter');
    expect(library.ok(), `library listing failed: HTTP ${library.status()}`).toBe(true);
    const items = extractLibraryItems(libraryBody);
    const trackId = items[0]?.id;
    expect(trackId, 'meter needs the ingested track — ingest spec must run first').toBeTruthy();
    const streamUrl = `${baseURL}${API.stream(trackId as string)}`;
    const rangeRes = await apiGet(request, streamUrl, { ...headers, Range: 'bytes=0-0' }, 'meter');
    assertNoAccessWall(
      { status: rangeRes.status(), headers: rangeRes.headers(), bodyText: '', url: streamUrl },
      'meter',
    );
    expect(rangeRes.status(), 'deterministic Range GET did not return 206').toBe(206);

    await applyAccountToPage(page, account, baseURL);
    await page.goto(`${baseURL}/library/tracks`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
    await waitForHydration(page, 'meter');
    const player = page.getByTestId(TESTIDS.audioPlayer);
    const playerVisible = await player
      .waitFor({ state: 'visible', timeout: 10_000 })
      .then(() => true)
      .catch(() => false);
    if (playerVisible) {
      await page.getByTestId(TESTIDS.libraryItem).first().getByRole('button', { name: /^Play / }).click().catch(() => {});
      await page.waitForTimeout(2_000);
    }

    await expect(async () => {
      const res = await apiGet(request, usageUrl, headers, 'meter');
      const body = await readApiBody(res, usageUrl, 'meter');
      expect(res.ok()).toBe(true);
      expect(extractUsageBytes(JSON.parse(body))).toBeGreaterThan(before);
    }).toPass({ timeout: 60_000 });

    const metaRes = await apiGet(request, usageUrl, headers, 'meter');
    const metaBody = await readApiBody(metaRes, usageUrl, 'meter');
    expect(metaRes.ok(), `usage read failed: HTTP ${metaRes.status()}`).toBe(true);
    const meta = extractPlanMeta(JSON.parse(metaBody));
    expect(meta.used).toBeLessThanOrEqual(meta.limit);
  });

  test('ingested audio actually plays in the browser', async ({ page, request }) => {
    const baseURL = stagingBaseUrl('skip', 'playback');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    if (userNzbIngestRetired()) {
      test.skip(true, USER_NZB_RETIRED_SKIP);
      return;
    }
    const account = sharedAccount ?? (await tryMintTestAccount(request, baseURL));
    if (realNzbActive()) {
      test.skip(true, REAL_NZB_RAR_SKIP);
      return;
    }
    requireApiAccount(account, 'playback');

    const pageErrorNames: string[] = [];
    page.on('pageerror', (error) => pageErrorNames.push(error.name || 'Error'));

    await applyAccountToPage(page, account, baseURL);
    await page.goto(`${baseURL}/library/tracks`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
    await waitForHydration(page, 'ingest');
    const item = page.getByTestId(TESTIDS.libraryItem).first();
    await expect(item, 'synthetic staged track missing from library — ingest spec must run first').toBeVisible({
      timeout: 60_000,
    });

    await item.getByRole('button', { name: /^Play / }).click();
    const audio = page.getByTestId(TESTIDS.audioPlayer);
    await expect(audio, 'selecting the library track did not show the audio player').toBeVisible({
      timeout: 15_000,
    });

    await audio.evaluate(observePlayback, 'arm' as const);
    const snapshot = () => audio.evaluate(observePlayback, 'sample' as const);

    await expect
      .poll(async () => (await snapshot()).hasSource, {
        timeout: 15_000,
        message: 'audio player never loaded the synthetic track after selection',
      })
      .toBe(true);

    let before = await snapshot();
    if (playbackFailure(before, 0) !== null) {
      let baseline: number;
      if (before.paused) {
        const start = await audio.evaluate(observePlayback, 'reset' as const);
        baseline = start.hasSource && !start.ended ? start.currentTime || 0 : 0;
        await togglePlayViaPlayerUi(page, audio);
      } else {
        baseline = before.maxCurrentTime;
      }
      await expect
        .poll(async () => playbackFailure(await snapshot(), baseline), {
          timeout: 15_000,
          message: 'ingested audio did not enter the playing state and advance',
        })
        .toBeNull();
      before = await snapshot();
    }
    expect(playbackFailure(before, 0), 'final playback evidence regressed').toBeNull();
    expect(pageErrorNames, 'page errors during browser playback').toEqual([]);
  });

  test.fixme('ingested track carries recording_mbids', async ({ request }) => {
    const baseURL = stagingBaseUrl('skip', 'recording-mbids');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    const account = sharedAccount ?? (await tryMintTestAccount(request, baseURL));
    requireApiAccount(account, 'recording-mbids');
    const headers = accountHeaders(account);
    const libraryUrl = `${baseURL}${API.library}`;
    await expect(async () => {
      const library = await apiGet(request, libraryUrl, headers, 'recording-mbids');
      const libraryBody = await readApiBody(library, libraryUrl, 'recording-mbids');
      expect(library.ok(), `library listing failed: HTTP ${library.status()}`).toBe(true);
      const items = extractLibraryItems(libraryBody);
      expect(items.length, 'library is empty — ingest spec must run first').toBeGreaterThan(0);
      const mbids = extractRecordingMbids(items[0]);
      expect(
        mbids.length,
        '[recording-mbids] ingested track carries an empty recording_mbids list',
      ).toBeGreaterThan(0);
    }).toPass({ timeout: 60_000 });
  });

  test('player UI seek moves the active audio position and playback continues', async ({
    page,
    request,
  }) => {
    const baseURL = stagingBaseUrl('skip', 'player-seek');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    if (userNzbIngestRetired()) {
      test.skip(true, USER_NZB_RETIRED_SKIP);
      return;
    }
    const account = sharedAccount ?? (await tryMintTestAccount(request, baseURL));
    if (realNzbActive()) {
      test.skip(true, REAL_NZB_RAR_SKIP);
      return;
    }
    requireApiAccount(account, 'player-seek');

    const pageErrors: string[] = [];
    page.on('pageerror', (error) => pageErrors.push(error.message));

    await applyAccountToPage(page, account, baseURL);
    await page.goto(`${baseURL}/library/tracks`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
    await waitForHydration(page, 'ingest');
    const firstTrack = page.getByTestId(TESTIDS.libraryItem).first();
    await expect(
      firstTrack,
      'ingested track missing from library — ingest spec must run first',
    ).toBeVisible({ timeout: 60_000 });
    await firstTrack.getByRole('button', { name: /^Play / }).click();

    const player = page.getByTestId(TESTIDS.audioPlayer);
    await expect(
      player,
      'clicking the ingested track did not surface the audio player',
    ).toBeVisible({ timeout: 15_000 });

    const audioState = (): Promise<{
      currentTime: number;
      duration: number;
      paused: boolean;
      ended: boolean;
      errorCode: number | null;
      hasSource: boolean;
    }> =>
      player.evaluate((element) => {
        const audio = element as HTMLAudioElement;
        return {
          currentTime: audio.currentTime,
          duration: audio.duration,
          paused: audio.paused,
          ended: audio.ended,
          errorCode: audio.error?.code ?? null,
          hasSource: audio.currentSrc !== '',
        };
      });

    await expect
      .poll(
        async () => {
          const { duration } = await audioState();
          return Number.isFinite(duration) ? duration : 0;
        },
        {
          timeout: 30_000,
          message: 'player never reported a finite duration for the ingested track',
        },
      )
      .toBeGreaterThan(0);
    const ready = await audioState();
    expect(ready.hasSource, 'player has no media source for the selected track').toBe(true);
    expect(ready.errorCode, 'player reported a media error before seeking').toBeNull();

    if (!ready.paused) {
      await togglePlayViaPlayerUi(page, player);
    }
    await expect
      .poll(async () => (await audioState()).paused, {
        timeout: 15_000,
        message: 'player did not reach a paused state before the seek',
      })
      .toBe(true);
    const beforeSeek = await audioState();

    await player.evaluate((element) => {
      const audio = element as HTMLAudioElement & { __seeked?: number };
      audio.__seeked = 0;
      audio.addEventListener('seeked', () => {
        audio.__seeked = (audio.__seeked ?? 0) + 1;
      });
    });
    const seekTarget = await seekViaPlayerUi(page, player, 0.55);

    await expect
      .poll(
        async () => {
          const state = await audioState();
          const seeked = await player.evaluate(
            (element) =>
              (element as HTMLAudioElement & { __seeked?: number }).__seeked ?? 0,
          );
          return seekProofFailure(state, seekTarget.fraction, seeked > 0);
        },
        {
          timeout: 15_000,
          message: 'seeking via the player UI did not move the paused audio position',
        },
      )
      .toBeNull();
    const afterSeek = await audioState();
    expect(afterSeek.errorCode, 'player reported a media error after seeking').toBeNull();

    await player.evaluate((element) => {
      const audio = element as HTMLAudioElement & { __resumeMin?: number };
      audio.__resumeMin = audio.currentTime;
      audio.addEventListener('timeupdate', () => {
        audio.__resumeMin = Math.min(audio.__resumeMin ?? Infinity, audio.currentTime);
      });
    });
    await togglePlayViaPlayerUi(page, player);
    let polledMin = Infinity;
    await expect
      .poll(
        async () => {
          const { currentTime } = await audioState();
          if (Number.isFinite(currentTime)) {
            polledMin = Math.min(polledMin, currentTime);
          }
          return currentTime;
        },
        {
          timeout: 15_000,
          message: 'playback did not continue from the seeked position',
        },
      )
      .toBeGreaterThan(afterSeek.currentTime);
    const eventMin = await player.evaluate(
      (element) =>
        (element as HTMLAudioElement & { __resumeMin?: number }).__resumeMin,
    );
    const resumeMin = Math.min(eventMin ?? Infinity, polledMin);
    expect(
      Number.isFinite(resumeMin),
      'no playback position was sampled during resumed playback',
    ).toBe(true);
    expect(
      resumeMin,
      'playback restarted instead of continuing from the seek',
    ).toBeGreaterThanOrEqual(resumeFloorAfterSeek(afterSeek.currentTime, beforeSeek.duration));
    const continued = await audioState();
    expect(continued.errorCode, 'player reported a media error after resuming').toBeNull();
    expect(pageErrors, `page errors during player seek: ${pageErrors.join('; ')}`).toEqual([]);
  });

  test('Media Session metadata reflects the playing ingested track', async ({ page, request }) => {
    const baseURL = stagingBaseUrl('skip', 'media-session');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    if (userNzbIngestRetired()) {
      test.skip(true, USER_NZB_RETIRED_SKIP);
      return;
    }
    const account = sharedAccount ?? (await tryMintTestAccount(request, baseURL));
    if (realNzbActive()) {
      test.skip(true, REAL_NZB_RAR_SKIP);
      return;
    }
    requireApiAccount(account, 'media-session');

    const pageErrorNames: string[] = [];
    page.on('pageerror', (error) => pageErrorNames.push(error.name || 'Error'));

    const headers = accountHeaders(account);
    const libraryUrl = `${baseURL}${API.library}`;
    const library = await apiGet(request, libraryUrl, headers, 'media-session');
    const libraryBody = await readApiBody(library, libraryUrl, 'media-session');
    expect(library.ok(), `library listing failed: HTTP ${library.status()}`).toBe(true);
    let libraryItems: unknown;
    try {
      libraryItems = JSON.parse(libraryBody) as unknown;
    } catch {
      libraryItems = [];
    }
    const first = (Array.isArray(libraryItems) ? libraryItems : [])[0] as Record<string, unknown>;
    const titleOf = (value: unknown): string | null =>
      typeof value === 'string' && value.trim() !== '' ? value : null;
    const expectedTitle =
      titleOf(first?.title) ?? titleOf(first?.name) ?? titleOf(first?.track_title);
    expect(
      expectedTitle,
      'library API returned no usable track title (keys: ' +
        `${Object.keys((first as object) ?? {}).join(', ') || '(empty)'}) — ` +
        'the contract drifted; update the title keys + this spec together',
    ).toBeTruthy();
    const expected: ExpectedTrack = {
      title: expectedTitle as string,
      artist: titleOf(first?.artist) ?? titleOf(first?.artist_name),
    };

    await applyAccountToPage(page, account, baseURL);
    await page.goto(`${baseURL}/library/tracks`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
    await waitForHydration(page, 'ingest');
    const item = page.getByTestId(TESTIDS.libraryItem).first();
    await expect(
      item,
      'ingested track missing from library — ingest spec must run first',
    ).toBeVisible({ timeout: 60_000 });
    await item.getByRole('button', { name: /^Play / }).click();
    const audio = page.getByTestId(TESTIDS.audioPlayer);
    await expect(
      audio,
      'selecting the library track did not show the audio player (player slice must land first)',
    ).toBeVisible({ timeout: 15_000 });

    await audio.evaluate((element) => {
      const player = element as HTMLAudioElement & {
        __nnMediaSession?: { sawPlaying: boolean; maxTime: number };
      };
      const recorder = {
        sawPlaying: !player.paused && !player.ended,
        maxTime: Number.isFinite(player.currentTime) ? player.currentTime : 0,
      };
      player.__nnMediaSession = recorder;
      player.addEventListener('playing', () => {
        recorder.sawPlaying = true;
        recorder.maxTime = Math.max(recorder.maxTime, player.currentTime || 0);
      });
      player.addEventListener('timeupdate', () => {
        recorder.maxTime = Math.max(recorder.maxTime, player.currentTime || 0);
      });
    });
    await togglePlayViaPlayerUi(page, audio);
    await expect
      .poll(
        async () =>
          audio.evaluate((element) => {
            const player = element as HTMLAudioElement & {
              __nnMediaSession?: { sawPlaying: boolean; maxTime: number };
            };
            const recorder = player.__nnMediaSession ?? { sawPlaying: false, maxTime: 0 };
            const maxTime = Math.max(recorder.maxTime, player.currentTime || 0);
            const errored = player.error !== null;
            const advancing =
              recorder.sawPlaying || !player.paused || player.ended ? maxTime > 0 : false;
            return !errored && advancing && Number.isFinite(player.duration) && player.duration > 0;
          }),
        {
          timeout: 15_000,
          message:
            'audio element never entered an advancing playing state for the Media Session read',
        },
      )
      .toBe(true);

    const readMetadata = (): Promise<MediaSessionSnapshot | null> =>
      page.evaluate(() => {
        const metadata = navigator.mediaSession?.metadata;
        if (!metadata) return null;
        return {
          title: typeof metadata.title === 'string' ? metadata.title : null,
          artist: typeof metadata.artist === 'string' ? metadata.artist : null,
          artworkSrcs: (metadata.artwork ?? []).map((entry) => entry.src),
        };
      });
    await expect
      .poll(async () => mediaSessionFailure(await readMetadata(), expected), {
        timeout: 15_000,
        message: 'Media Session metadata does not reflect the playing ingested track',
      })
      .toBeNull();
    expect(
      mediaSessionFailure(await readMetadata(), expected),
      'final Media Session metadata regressed',
    ).toBeNull();
    expect(pageErrorNames, 'page errors during Media Session playback').toEqual([]);
  });
});

test.describe('plan limit', () => {
  test.describe.configure({ timeout: 300_000 });

  test('over-limit staging account is refused with a plan-limit status', async ({
    request,
  }) => {
    const baseURL = stagingBaseUrl('skip', 'plan-limit-stream');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    if (userNzbIngestRetired()) {
      test.skip(true, USER_NZB_RETIRED_SKIP);
      return;
    }
    if (realNzbActive()) {
      test.skip(true, REAL_NZB_RAR_SKIP);
      return;
    }
    const capped = await mintCappedAccount(request, baseURL, 'plan-limit-stream');
    const headers = accountHeaders(capped);
    const libraryUrl = `${baseURL}${API.library}`;
    const readTrackId = async (): Promise<string | undefined> => {
      const library = await apiGet(request, libraryUrl, headers, 'plan-limit-stream');
      const libraryBody = await readApiBody(library, libraryUrl, 'plan-limit-stream');
      let items: Array<Record<string, unknown>>;
      try {
        items = extractLibraryItems(libraryBody);
      } catch {
        let code: string | null = null;
        try {
          code = extractLimitCode(libraryBody, 'plan-limit-stream');
        } catch {
          code = null;
        }
        if (code) {
          throw new Error(
            `[plan-limit-stream] library listing for the capped account is itself refused ` +
              `with limit code '${code}': the stream leg cannot reach a track — ` +
              `the overlimit seam must pre-seed a streamable track when listing is capped.`,
          );
        }
        items = [];
      }
      const trackId = items[0]?.id;
      return typeof trackId === 'string' ? trackId : undefined;
    };
    const trackId = await readTrackId();
    expect(
      trackId,
      'library is empty for the capped account: the overlimit seam must pre-seed ' +
        'a streamable track (user NZB ingest is retired, so no upload path can fill it)',
    ).toBeTruthy();
    const streamUrl = `${baseURL}${API.stream(trackId as string)}`;
    const res = await apiGet(
      request,
      streamUrl,
      { ...headers, Range: 'bytes=0-8' },
      'plan-limit-stream',
    );
    const bodyText = await readApiBody(res, streamUrl, 'plan-limit-stream');
    assertPlanLimitRefusal({
      status: res.status(),
      headers: res.headers(),
      bodyText,
      secrets: cappedSecrets(capped),
      context: 'plan-limit-stream',
    });
  });

});
