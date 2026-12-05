import { test, type Browser, type Page } from '@playwright/test';
import { appendFileSync } from 'node:fs';
import { stagingBaseUrl } from '../helpers/access.js';
import { applyAccountToPage, requireApiAccount, tryMintTestAccount, waitForHydration } from '../helpers/accounts.js';
import { assertServingBuildMatchesPromotion } from '../helpers/build-identity-live.js';
import { cwvSampleResult, emptyCwvSample, measureColdPage } from '../helpers/cwv.js';

const publicRoutes = [
  ['/', 'NNTune'],
  ['/login', 'Sign in'],
  ['/signup', 'Get started'],
  ['/pricing', 'Plans and pricing'],
  ['/demo/player', 'Player resilience demo'],
] as const;
const memberRoutes = [
  ['/home', 'Home'],
  ['/library', 'Library'],
  ['/now-playing', 'Now Playing'],
] as const;

async function useColdPage<T>(browser: Browser, probe: (page: Page) => Promise<T>): Promise<T> {
  const context = await browser.newContext({ viewport: { width: 1280, height: 720 }, serviceWorkers: 'block' });
  try {
    return await probe(await context.newPage());
  } finally {
    await context.close();
  }
}

async function exerciseControl(page: Page, member: boolean) {
  if (member) {
    await page.getByRole('button', { name: 'Account menu' }).click({ timeout: 5_000 });
    await page.getByRole('menuitem', { name: 'Settings' }).waitFor({ timeout: 5_000 });
  } else {
    const appearance = page.getByRole('combobox', { name: 'Appearance' });
    await appearance.press('End', { timeout: 5_000 });
    await page.locator('html[data-appearance="dark"]').waitFor({ state: 'attached', timeout: 5_000 });
  }
}

test('enforce staging cold-load CWV budgets', { tag: '@cwv' }, async ({ browser, request }) => {
  const baseURL = stagingBaseUrl('fail-closed', 'cwv');
  if (!baseURL) throw new Error('Staging CWV requires a configured base URL.');
  test.setTimeout(10 * 60_000);

  const publish = (line: string) => {
    console.log(line);
    if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${line}\n`);
  };
  publish('\n## Staging cold-load CWV budgets\n');
  const servingBuild = () => assertServingBuildMatchesPromotion(request, baseURL, 'cwv', () => {}).catch(() => null);
  const opening = await servingBuild();
  if (!opening) {
    publish('Sample unavailable. The opening build identity check did not pass.');
    throw new Error('Staging CWV requires a verified opening build.');
  }
  publish('Use these rows as a baseline only when the closing web build verification appears.\n');
  publish('| Route | Page gzip B | JS gzip B | LCP ms | INP ms | CLS | Result |');
  publish('| --- | ---: | ---: | ---: | ---: | ---: | --- |');

  const account = await tryMintTestAccount(request, baseURL).catch(() => null);
  let withinTargets = true;
  for (const [member, routes] of [[false, publicRoutes], [true, memberRoutes]] as const) {
    for (const [path, heading] of routes) {
      const sample = await test.step(`measure ${path}`, async () => {
        const unavailable = emptyCwvSample();
        try {
          if (member) {
            unavailable.stage = 'account';
            requireApiAccount(account, 'cwv');
          }
          unavailable.stage = 'navigation';
          return await useColdPage(browser, async (page) => {
            await applyAccountToPage(page, member ? account : null, baseURL);
            return measureColdPage(page, `${baseURL}${path}`, async () => {
              await page.getByRole('heading', { level: 1, name: heading, exact: true }).waitFor({ timeout: 5_000 });
              await waitForHydration(page, 'cwv');
            }, () => exerciseControl(page, member));
          });
        } catch {
          // Account/browser errors can contain credential-bearing state.
          return unavailable;
        }
      });
      const metrics = [sample.pageGzip, sample.jsGzip, sample.LCP, sample.INP, sample.CLS];
      const result = cwvSampleResult(sample);
      withinTargets &&= result === 'within targets';
      const label = result === 'incomplete' ? `${result} (${sample.stage})` : result;
      publish(`| ${path} | ${metrics.map((value) => value ?? 'unavailable').join(' | ')} | ${label} |`);
    }
  }

  if (await servingBuild() !== opening) {
    publish('\nThe closing build identity check did not pass. These numbers cannot baseline the deployed build.');
    throw new Error('Staging CWV requires a verified closing build.');
  }
  publish(`\nServing web build verified before and after collection: \`${opening}\`.`);
  if (!withinTargets) throw new Error('Staging CWV requires a complete, within-budget sample for every route.');
});
