import { expect, test, type APIResponse, type Browser, type Page, type Request } from '@playwright/test';
import { appendFileSync } from 'node:fs';
import { stagingBaseUrl } from '../helpers/access.js';
import { applyAccountToPage, requireApiAccount, tryMintTestAccount, waitForHydration } from '../helpers/accounts.js';
import { assertServingBuildMatchesPromotion } from '../helpers/build-identity-live.js';
import { cwvSampleResult, cwvTargets, emptyCwvSample, isDemoAudioPreload, measureColdPage } from '../helpers/cwv.js';

const controlTimeout = { timeout: 5_000 };

const publicRoutes = [
  ['/', 'NNTune', async (page: Page) => {
    // The landing page only has links. Exercise keyboard navigation in its
    // account actions while keeping this document alive for Event Timing.
    await page.getByRole('link', { name: 'Register', exact: true }).press('Shift+Tab', controlTimeout);
    await expect(page.getByRole('link', { name: 'Log in', exact: true })).toBeFocused(controlTimeout);
  }],
  ['/login', 'Sign in', typeInEmail],
  ['/signup', 'Get started', typeInEmail],
  ['/pricing', 'Plans and pricing', changeAppearance],
  ['/demo/player', 'Player resilience demo', async (page: Page) => {
    const radio = page.getByRole('checkbox', { name: 'Continue with radio when queue ends', exact: true });
    await expect(radio).toBeChecked(controlTimeout);
    await radio.click(controlTimeout);
    await expect(radio).not.toBeChecked(controlTimeout);
  }],
] as const;
const memberRoutes = [
  ['/home', 'Home', openAccountMenu],
  ['/library', 'Library', openAccountMenu],
  ['/now-playing', 'Now Playing', changeAppearance],
] as const;

async function useColdPage<T>(browser: Browser, probe: (page: Page) => Promise<T>): Promise<T> {
  const context = await browser.newContext({ viewport: { width: 1280, height: 720 }, serviceWorkers: 'block' });
  try {
    return await probe(await context.newPage());
  } finally {
    await context.close();
  }
}

async function typeInEmail(page: Page) {
  const email = page.getByRole('textbox', { name: 'Email', exact: true });
  await email.press('a', controlTimeout);
  await expect(email).toHaveValue('a', controlTimeout);
}

async function changeAppearance(page: Page) {
  const appearance = page.getByRole('combobox', { name: 'Appearance', exact: true });
  await appearance.press('ArrowDown', controlTimeout);
  await expect(page.locator('html')).toHaveAttribute('data-appearance', 'light', controlTimeout);
}

async function openAccountMenu(page: Page) {
  await page.getByRole('button', { name: 'Account menu', exact: true }).click(controlTimeout);
  await expect(page.getByRole('menuitem', { name: 'Settings', exact: true })).toBeVisible(controlTimeout);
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
  const composition: string[] = [];

  const account = await tryMintTestAccount(request, baseURL).catch(() => null);
  let withinTargets = true;
  for (const [member, routes] of [[false, publicRoutes], [true, memberRoutes]] as const) {
    for (const [path, heading, interact] of routes) {
      const sample = await test.step(`measure ${path}`, async () => {
        const unavailable = emptyCwvSample();
        try {
          if (member) {
            unavailable.stage = 'account';
            requireApiAccount(account, 'cwv');
          }
          unavailable.stage = 'navigation';
          return await useColdPage(browser, async (page) => {
            const url = new URL(`${baseURL}${path}`);
            const proxyResponses = new WeakMap<Request, APIResponse>();
            await applyAccountToPage(page, member ? account : null, baseURL, async (_request, response, browserRequest) => {
              if (isDemoAudioPreload(browserRequest, url)) proxyResponses.set(browserRequest, response);
            });
            return measureColdPage(page, url.href, async () => {
              await page.getByRole('heading', { level: 1, name: heading, exact: true }).waitFor({ timeout: 5_000 });
              await waitForHydration(page, 'cwv');
            }, () => interact(page), proxyResponses);
          });
        } catch {
          // Account/browser errors can contain credential-bearing state.
          return unavailable;
        }
      });
      const inp = sample.stage === 'no interactive control' ? sample.stage : sample.INP;
      const metrics = [sample.pageGzip, sample.jsGzip, sample.LCP, inp, sample.CLS];
      const result = cwvSampleResult(sample);
      withinTargets &&= result === 'within targets';
      const label = result === 'incomplete' ? `${result} (${sample.stage})` : result;
      composition.push(`| ${path} | ${Object.entries(sample.byType ?? {}).sort((a, b) => b[1] - a[1]).map(([type, bytes]) => `${type} ${bytes}`).join(', ') || 'unavailable'} |`);
      publish(`| ${path} | ${metrics.map((value) => value ?? 'unavailable').join(' | ')} | ${label} |`);
      if (result !== 'within targets') {
        const over = Object.entries(cwvTargets).filter(([name, limit]) => (sample[name as keyof typeof cwvTargets] ?? Infinity) > limit)
          .map(([name, limit]) => `${name} ${sample[name as keyof typeof cwvTargets] ?? 'unavailable'} over budget ${limit}`);
        console.log(`::warning title=CWV cold-load::${path} ${over.length ? over.join(', ') : label}`);
      }
    }
  }

  publish('\n| Route | Page gzip B by resource type |');
  publish('| --- | --- |');
  composition.forEach(publish);

  if (await servingBuild() !== opening) {
    publish('\nThe closing build identity check did not pass. These numbers cannot baseline the deployed build.');
    throw new Error('Staging CWV requires a verified closing build.');
  }
  publish(`\nServing web build verified before and after collection: \`${opening}\`.`);
  if (!withinTargets) throw new Error('Staging CWV requires a complete, within-budget sample for every route.');
});
