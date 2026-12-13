// Signed-in proof for a PR preview, run by deploy-test-site.yml after SMOKE PASS (see docs/ops.md, "Browser proof in CI").
// An open tab follows "Allow explicit content" when another tab changes it, with no reload.

const SWITCH = { name: 'Allow explicit content' };

async function until(read, want, ms = 10_000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if ((await read()) === want) return true;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  return (await read()) === want;
}

async function openSettings(page, origin) {
  await page.goto(`${origin}/settings`, { waitUntil: 'domcontentloaded' });
  await page.locator('html[data-hydrated]').waitFor();
  const control = page.getByRole('switch', SWITCH);
  await control.waitFor();
  return control;
}

export default async function walk({ page, origin, shot, check }) {
  const first = await openSettings(page, origin);
  await page.evaluate(() => { window.__firstTab = true; });
  check('explicit-allowed-by-default', await first.isChecked());
  await shot('first-tab-explicit-on');

  const second = await page.context().newPage();
  const other = await openSettings(second, origin);
  const still = () => page.evaluate(() => window.__firstTab === true);

  await other.click();
  check('second-tab-turned-explicit-off', await until(() => other.isChecked(), false));
  check('first-tab-follows-explicit-off', await until(() => first.isChecked(), false));
  check('first-tab-was-not-reloaded', await still());
  await shot('first-tab-explicit-off');

  await other.click();
  check('first-tab-follows-explicit-on', await until(() => first.isChecked(), true));
  check('first-tab-still-not-reloaded', await still());
  await shot('first-tab-explicit-on-again');
  await second.close();
}
