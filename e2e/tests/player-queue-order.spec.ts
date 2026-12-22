import { test, expect } from '@playwright/test';
import { API, TESTIDS } from '../helpers/contract.js';
import { readApiBody, stagingBaseUrl } from '../helpers/access.js';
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
import { queueOrderFailure } from '../helpers/queue-order.js';
import {
  RAR_PLAYBACK_FOLLOW_UP,
  REAL_NZB_RAR_SKIP,
  realNzbActive,
  requireRealNzbFixture,
} from '../helpers/real-nzb-fixture.js';

test.skip(
  !process.env.STAGING_BASE_URL,
  'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.',
);

const QUEUE_ITEM = 'queue-item';
const NOW_PLAYING = 'now-playing';

const USER_NZB_RETIRED_SKIP =
  'user NZB ingest retired (TWO-1630); reseeds when admin ingest can seed a curated track on staging';

function userNzbIngestRetired(): boolean {
  return true;
}

test.describe.serial('player queue follows library-selection order', () => {
  test.describe.configure({ timeout: 600_000 });

  let sharedAccount: TestAccount | null = null;

  test('NZB fixture ingests and appears in the library', async ({ page, request }, testInfo) => {
    const baseURL = stagingBaseUrl('skip', 'queue-order-ingest');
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
    const stagedNzb = requireRealNzbFixture();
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
    await waitForHydration(page, 'player-queue-order');
    const fileInput = page.getByTestId(TESTIDS.importFile);
    await expect(fileInput, 'NZB import control missing').toBeAttached({ timeout: 15_000 });
    await fileInput.setInputFiles(stagedNzb);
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

  test('player queue advances in library-selection order', async ({ page, request }) => {
    const baseURL = stagingBaseUrl('skip', 'queue-order');
    if (!baseURL) {
      test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
      return;
    }
    if (userNzbIngestRetired()) {
      test.skip(true, USER_NZB_RETIRED_SKIP);
      return;
    }
    if (realNzbActive()) {
      test.skip(true, `${REAL_NZB_RAR_SKIP} (un-parks under ${RAR_PLAYBACK_FOLLOW_UP})`);
      return;
    }
    const account = sharedAccount ?? (await tryMintTestAccount(request, baseURL));
    requireApiAccount(account, 'queue-order');
    const headers = accountHeaders(account);

    const libraryUrl = `${baseURL}${API.library}`;
    const library = await apiGet(request, libraryUrl, headers, 'queue-order');
    const libraryBody = await readApiBody(library, libraryUrl, 'queue-order');
    expect(library.ok(), `library listing failed: HTTP ${library.status()}`).toBe(true);
    const parsed: unknown = JSON.parse(libraryBody) as unknown;
    const apiItems = (Array.isArray(parsed) ? parsed : (parsed as { items?: unknown }).items) as
      | Array<{ id?: string; title?: string }>
      | undefined;
    const apiIds = Array.isArray(apiItems)
      ? apiItems.map((item) => item?.id).filter((id): id is string => typeof id === 'string')
      : [];
    expect(
      apiIds.length,
      '[queue-order] library holds fewer than 2 tracks — queue-order needs ≥2',
    ).toBeGreaterThanOrEqual(2);

    const pageErrorNames: string[] = [];
    page.on('pageerror', (error) => pageErrorNames.push(error.name || 'Error'));

    await applyAccountToPage(page, account, baseURL);
    await page.goto(`${baseURL}/library/tracks`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
    await waitForHydration(page, 'player-queue-order');
    const rows = page.getByTestId(TESTIDS.libraryItem);
    await expect(
      rows.first(),
      'ingested tracks missing from library — ingest test must run first',
    ).toBeVisible({ timeout: 60_000 });

    const libraryOrder = await rows.evaluateAll((items) =>
      items.map((item) => item.getAttribute('data-id')),
    );
    expect(
      libraryOrder.every((id): id is string => typeof id === 'string' && id.length > 0),
      '[queue-order] library rows must carry data-id (TESTIDS.libraryItem contract)',
    ).toBe(true);
    const selectionOrder = libraryOrder as string[];
    expect(
      selectionOrder.length,
      '[queue-order] rendered library holds fewer than 2 tracks — queue-order needs ≥2',
    ).toBeGreaterThanOrEqual(2);

    for (let index = 0; index < selectionOrder.length; index += 1) {
      await rows.nth(index).getByTestId(TESTIDS.trackMore).click();
      await page.getByRole('menuitem', { name: 'Add to queue', exact: true }).click();
    }
    const playerBar = page.getByRole('region', { name: 'Player', exact: true });
    await playerBar.getByRole('button', { name: 'Queue', exact: true }).click();

    const readQueue = async (): Promise<string[] | null> => {
      const items = page.getByTestId(QUEUE_ITEM);
      if ((await items.count()) === 0) return null;
      const ids = await items.evaluateAll((elements) =>
        elements.map(
          (element) => element.getAttribute('data-track-id') ?? element.getAttribute('data-id'),
        ),
      );
      if (ids.some((id) => typeof id !== 'string' || (id as string).length === 0)) return null;
      return ids as string[];
    };
    await expect
      .poll(async () => queueOrderFailure(selectionOrder, await readQueue()), {
        timeout: 15_000,
        message:
          'player queue did not converge on library-selection order ' +
          '(missing queue-item/now-playing hooks or a divergent order)',
      })
      .toBeNull();

    const secondTitle = apiItems?.find((item) => item.id === selectionOrder[1])?.title || selectionOrder[1]!;
    await playerBar.getByRole('button', { name: 'Next track', exact: true }).click();
    await expect(
      page.getByTestId(NOW_PLAYING),
      `advancing the queue must surface the second selected track (${NOW_PLAYING} naming it)`,
    ).toContainText(secondTitle, { timeout: 15_000 });

    expect(pageErrorNames, 'page errors during queue-order playback').toEqual([]);
  });
});
