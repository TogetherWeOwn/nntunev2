import { expect } from '@playwright/test';
import albumVersions, { showUnavailable } from './album-versions.ts';
import devices from './devices.mjs';
import discography from './discography.mjs';

function submitsRequest(request) {
  if (['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return false;
  const path = new URL(request.url()).pathname.replace(/\/+$/, '');
  return path === '/v1/track-requests' || path === '/v1/track-requests/retry' ||
    path === '/v1/live-requests' || path === '/v1/me/track-requests' || path.startsWith('/v1/me/track-requests/');
}

async function previewEditions({ page, origin, check }) {
  const original = '460094ec-b903-5483-93cb-a427f2b07c8e';
  const remaster = '2d9de022-7c56-5a1a-a3d6-ee8fd77f567f';
  const detail = `${origin}/v1/release-groups/`;
  // A minted member has playback off. Even playable=1 returns both empty editions.
  const hidden = [];
  const opened = [];
  const observe = response => {
    const url = response.url();
    if (url === detail + remaster + '?playable=1') hidden.push(response.json().catch(() => null));
    if (url === detail + original) opened.push(response.json().catch(() => null));
  };
  page.on('response', observe);
  await albumVersions({ page, origin, check });
  page.off('response', observe);
  expect(hidden.length).toBeGreaterThanOrEqual(2);
  for (const body of await Promise.all(hidden)) expect(body?.tracks).toHaveLength(3);
  expect(opened.length).toBeGreaterThanOrEqual(1);
  for (const body of await Promise.all(opened)) expect(body?.album.release_mbid).toBe(original);
  check('preview-empty-editions-hidden-after-reload', true);

  const main = page.getByRole('main');
  const title = 'Paper Boats (2023 Remaster)';
  const shelf = main.getByRole('region', { name: 'Other versions' });
  const back = shelf.getByRole('link', { name: title, exact: true });
  for (const reload of [false, true]) {
    const [read] = await Promise.all([page.waitForResponse(detail + remaster), reload ? page.reload() : back.click()]);
    expect(read.status()).toBe(200);
    expect((await read.json()).album.release_mbid).toBe(remaster);
    await expect(page).toHaveURL(`${origin}/album/${remaster}`);
    await expect(main.getByRole('heading', { level: 1, name: title, exact: true })).toBeVisible();
    await expect(main.getByRole('button', { name: `Request ${title}`, exact: true })).toBeVisible();
    await expect(shelf.getByRole('link')).toHaveAttribute('href', `/album/${original}`);
  }
  check('preview-selected-edition-return-and-reload', true);
}

// Client-only control. A minted member has no playable songs. Serve two separate fixture
// IDs unfiltered so hiding the entire shelf would fail even with playback off.
async function mixedFixture({ page, origin, check }) {
  const id = n => `bbbbbbbb-0000-4000-8000-${String(n).padStart(12, '0')}`;
  const empty = { release_mbid: id(1), title: 'Tides', track_count: 1, playable_count: 0 };
  const deluxe = { release_mbid: id(2), title: 'Tides (Deluxe)', track_count: 2, playable_count: 1 };
  const versions = [empty, deluxe];
  for (const edition of versions) {
    const { release_mbid, title } = edition;
    const tracks = [{ mbid: id(3), release_mbid, title: 'Low water', track_no: 1, available: false }];
    if (edition === deluxe) tracks.push({ mbid: id(4), release_mbid, title: 'Bonus', track_no: 2, available: true, track_id: id(5) });
    const json = { album: { mbid: id(6), release_mbid, title }, tracks, versions };
    await page.route(url => url.origin === origin && url.pathname === `/v1/release-groups/${release_mbid}`,
      route => route.request().method() === 'GET' ? route.fulfill({ json }) : route.fallback());
  }

  const main = page.getByRole('main');
  const shelf = main.getByRole('region', { name: 'Other versions' });
  const selected = edition => main.getByRole('heading', { level: 1, name: edition.title, exact: true });
  const link = edition => shelf.getByRole('link', { name: edition.title, exact: true });
  await showUnavailable(page, origin, false);
  await page.goto(`${origin}/album/${empty.release_mbid}`);
  await expect(page).toHaveURL(`${origin}/album/${empty.release_mbid}`);
  await expect(selected(empty)).toBeVisible();
  await expect(main.getByRole('button', { name: 'Nothing to play yet' })).toBeDisabled();
  await expect(shelf.getByRole('link')).toHaveCount(1);
  await expect(link(deluxe)).toHaveAttribute('href', `/album/${deluxe.release_mbid}`);
  await expect(main.getByRole('button', { name: /^Request / })).toHaveCount(0);
  await link(deluxe).click();
  await expect(page).toHaveURL(`${origin}/album/${deluxe.release_mbid}`);
  await expect(selected(deluxe)).toBeVisible();
  await expect(main.getByRole('button', { name: '2. Play Bonus', exact: true })).toBeEnabled();
  await expect(main.getByRole('button', { name: /^Request / })).toHaveCount(0);
  await expect(shelf).toHaveCount(0);
  check('fixture-playable-edition-retained', true);

  await showUnavailable(page, origin, true);
  await page.goto(`${origin}/album/${deluxe.release_mbid}`);
  await expect(selected(deluxe)).toBeVisible();
  await expect(shelf.getByRole('link')).toHaveCount(1);
  await expect(link(empty)).toHaveAttribute('href', `/album/${empty.release_mbid}`);
  await expect(shelf.getByRole('button', { name: 'Request Tides', exact: true })).toBeAttached();
  check('fixture-empty-edition-restored', true);
}

async function catalogueWalk({ page, origin, shot, check, device }) {
  const context = page.context();
  let attempted = false;
  // A cancelled or rejected submission may never have a response.
  context.on('request', request => { if (submitsRequest(request)) attempted = true; });
  try {
    await context.route('**/*', route => {
      const request = route.request();
      if (submitsRequest(request) || new URL(request.url()).origin !== origin) return route.abort();
      return route.fallback();
    });
    page.on('response', response => {
      if (response.status() >= 500) console.log(`HTTP ${response.status()} ${new URL(response.url()).pathname}`);
    });
    const desktop = page.viewportSize();
    await discography({ page, origin, shot, check });
    await page.setViewportSize(desktop);
    expect(page.viewportSize()).toEqual(desktop);

    await previewEditions({ page, origin, check });
    await mixedFixture({ page, origin, check });
  } finally {
    await context.close();
    check('request-context-closed', context.isClosed());
    check('no-request-submitted', !attempted);
  }
  await devices({ origin, check, device });
}

// Signed-in proof for a PR preview, run by deploy-test-site.yml after SMOKE PASS (see docs/ops.md, "Browser proof in CI").
// Private tester access: an invited stranger signs up normally, the owner gives them the hidden tester plan, then ends
// only their term. A second tester keeps access and their price. Each identity has its own browser and signs in
// through the app; timings and access snapshots print to the job log.

const ARTIST_ID = 'e0bd49e1-760f-58d3-920b-73e458d6fc58';
const ARTIST = `/artist/${ARTIST_ID}`;
// Recording "Dawn" in the synthetic preview catalogue (.github/scripts/site_catalogue.py).
const TRACK_ID = 'a1d65a6b-1a2f-587b-83f9-54db42c3e403';
const plays = [];
const SESSION = '__Host-nntune-session';
const PLAN = 'tester';
// The preview's request owner has a fixed id, so a reused database already holds it.
const OWNER_EMAIL = 'preview-request-owner@example.test';

const mailbox = (who) => `${who}-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}@example.test`;

async function post(page, path, body) {
  return page.evaluate(async ([path, body]) => {
    const response = await fetch(path, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body), credentials: 'include' });
    let json = null;
    try { json = await response.json(); } catch {}
    return { status: response.status, json };
  }, [path, body]);
}

// Calls the API the way the app does: the bound routes carry the session binding header, the rest do not.
async function api(page, method, path, body) {
  return page.evaluate(async ([method, path, body]) => {
    const headers = { 'content-type': 'application/json', 'x-nntune-page': '1' };
    let bindingStatus = null;
    if (path.startsWith('/v1/admin/') || path.startsWith('/v1/me/') || path === '/v1/plays' || path === '/v1/billing/checkout') {
      const bound = await fetch('/v1/me/likes/session', { credentials: 'include', cache: 'no-store', redirect: 'error', headers });
      bindingStatus = bound.status;
      const binding = (await bound.json().catch(() => ({})))?.session_binding;
      if (method !== 'GET' && (!bound.ok || !binding)) throw new Error(`Missing session binding for ${path} (HTTP ${bound.status})`);
      if (typeof binding === 'string') headers['x-nntune-session-binding'] = binding;
    }
    const response = await fetch(path, { method, headers, credentials: 'include', ...(body && { body: JSON.stringify(body) }) });
    let json = null;
    try { json = await response.json(); } catch {}
    return { status: response.status, json, bindingStatus };
  }, [method, path, body ?? null]);
}

async function open(page, origin, path) {
  await page.goto(`${origin}${path}`, { waitUntil: 'domcontentloaded' });
  await page.locator('html[data-hydrated]').waitFor();
}

const session = async (page) => (await page.context().cookies()).find((cookie) => cookie.name === SESSION)?.value;

async function emailCode(page, email, previous = null) {
  for (let attempt = 0; attempt < 20; attempt += 1) {
    const found = await post(page, '/api/test-codes', { email });
    const token = found.json?.magic_token;
    if (found.status === 200 && typeof token === 'string' && token !== previous) return token;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  throw new Error('no email code issued');
}

// Creates the account only; every identity then signs in through the app. The owner may already exist.
async function mint(page, email, role) {
  const minted = await post(page, '/api/test-accounts', { email, ...(role && { role }) });
  if (minted.status !== 201 && !(role === 'admin' && minted.status === 422)) throw new Error(`mint failed (HTTP ${minted.status})`);
}

// The app's own email sign-in. The seam returns the latest code, so wait for one newer than any earlier code.
async function signIn(page, origin, email) {
  await open(page, origin, '/login');
  const previous = (await post(page, '/api/test-codes', { email })).json?.magic_token ?? null;
  await page.locator('#login-email').fill(email);
  await page.getByRole('button', { name: 'Email me a sign-in link' }).click();
  const token = await emailCode(page, email, previous);
  await open(page, origin, `/auth/magic?token=${encodeURIComponent(token)}`);
  await page.getByRole('button', { name: /sign in|continue/i }).first().click();
  await page.waitForURL(/\/(library|account\/billing|pricing)/, { timeout: 30_000 });
}

async function signOut(page, origin) {
  await open(page, origin, '/account/security');
  await page.getByRole('button', { name: 'Sign out', exact: true }).click();
  await page.waitForURL(/\/login/, { timeout: 15_000 });
}

async function inviteFormShown(page, origin) {
  await open(page, origin, '/admin/invites/issue');
  return page.locator('#invite-email').waitFor({ timeout: 10_000 }).then(() => true, () => false);
}

async function issueInvite(page, origin, email) {
  await open(page, origin, '/admin/invites/issue');
  await page.locator('#invite-email').fill(email);
  await page.getByRole('button', { name: 'Create invite' }).click();
  return page.locator('#invite-link').inputValue();
}

async function signUp(page, link, email) {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  await cdp.send('WebAuthn.addVirtualAuthenticator', {
    options: { protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true },
  });
  await page.goto(link, { waitUntil: 'domcontentloaded' });
  await page.locator('html[data-hydrated]').waitFor();
  await page.locator('#signup-email').fill(email);
  await page.getByRole('button', { name: 'Create account with passkey' }).click();
  const code = await emailCode(page, email);
  await page.getByLabel('Email code').fill(code);
  await page.getByRole('button', { name: 'Finish creating account' }).click();
  await page.waitForURL(/\/(account\/billing|library)/, { timeout: 30_000 });
}

async function tick(box, want) {
  await box.waitFor();
  if ((await box.isChecked()) !== want) await box.click();
}

async function savePlan(page, origin, plan) {
  await open(page, origin, '/admin/track-requests');
  const existing = page.getByRole('button', { name: `Edit ${plan.id}`, exact: true });
  if (await existing.count()) await existing.click();
  else await page.locator('#plan-id').fill(plan.id);
  await page.locator('#plan-price').fill((plan.priceCents / 100).toFixed(2));
  await page.locator('#plan-hours').fill(String(plan.streamHoursMonth));
  await page.locator('#plan-streams').fill(String(plan.maxConcurrentStreams));
  await tick(page.locator('#plan-hidden'), plan.hidden);
  await tick(page.locator('#plan-enabled'), plan.enabled);
  // A click while the page is still loading is ignored, so retry until the page confirms the save.
  const saved = page.getByText(`Saved the ${plan.id} plan.`);
  for (let attempt = 0; attempt < 5 && !(await saved.count()); attempt += 1) {
    await page.getByRole('button', { name: /^(Create|Save) plan$/ }).click();
    await saved.waitFor({ timeout: 3000 }).catch(() => {});
  }
  await saved.waitFor();
}

// The existing Plan features section on the same page holds each plan's request setting.
async function enableRequests(page, origin, id) {
  await open(page, origin, '/admin/track-requests');
  await tick(page.locator(`#plan-${id}-enabled`), true);
  await tick(page.locator(`#plan-${id}-unlimited`), false);
  await page.locator(`#plan-${id}-quota`).fill('10000');
  // A reused preview database may already hold these settings; the page then keeps Save disabled.
  const save = page.getByRole('button', { name: `Save ${id}`, exact: true });
  if ((await save.getAttribute('aria-disabled')) === 'true') return;
  await save.click();
  await page.waitForTimeout(1500);
}

async function assign(page, origin, email) {
  await open(page, origin, '/admin/track-requests');
  await page.locator('#assign-email').fill(email);
  await page.locator('#assign-plan').selectOption(PLAN);
  await page.getByRole('button', { name: 'Assign plan' }).click();
  await page.getByRole('rowheader', { name: email, exact: true }).first().waitFor();
}

async function plans(page) {
  const read = await api(page, 'GET', '/v1/admin/plans');
  return read.status === 200 ? read.json : null;
}

// What one member can do right now, through the same routes the app uses.
async function access(page) {
  const library = await api(page, 'GET', '/v1/library');
  const artist = await api(page, 'GET', `/v1/artists/${ARTIST_ID}`);
  const requests = await api(page, 'GET', '/v1/me/track-requests');
  // Paid-mode play issue: browser playback answers 404 whenever private listening is off.
  const play = await api(page, 'POST', '/v1/plays', { track_id: TRACK_ID, session_id: crypto.randomUUID(), takeover: true });
  plays.push(play.status);
  return {
    library: library.status, libraryReason: library.json?.reason, artist: artist.status,
    canRequest: requests.status === 200 && requests.json?.eligible === true, requestsStatus: requests.status,
    play: play.status, playCode: play.json?.code ?? play.json?.error, playReason: play.json?.reason,
  };
}

// What a member saved or played. It closes with the term, and nothing in it is deleted.
const SAVED = ['library', 'playlists', 'likes', 'history', 'mixes', 'daylist?utc_offset=0'];

async function saved(page, who) {
  const seen = [];
  for (const name of SAVED) seen.push((await api(page, 'GET', `/v1/me/${name}`)).status);
  console.log(`saved data ${who}: ${SAVED.map((name, index) => `${name.split('?')[0]} ${seen[index]}`).join(', ')}`);
  return seen;
}

const shown = (who, stage, seen) =>
  console.log(`access ${who} ${stage}: library ${seen.library}${seen.libraryReason ? ` ${seen.libraryReason}` : ''}, artist ${seen.artist}, ` +
    `requests ${seen.canRequest ? 'yes' : `no (${seen.requestsStatus})`}, play ${seen.play} ${seen.playCode ?? ''} ${seen.playReason ?? ''}`.trimEnd());

// Time until the artist page shows its heading, or the paywall shows instead.
async function timeToAccess(page, origin) {
  const start = Date.now();
  await page.goto(`${origin}${ARTIST}`, { waitUntil: 'domcontentloaded' });
  await page.locator('html[data-hydrated]').waitFor();
  const outcome = await Promise.race([
    page.getByRole('heading', { level: 1 }).first().waitFor({ timeout: 20_000 }).then(() => 'page'),
    page.getByText(/choose a plan|subscription|subscribe/i).first().waitFor({ timeout: 20_000 }).then(() => 'paywall'),
  ]).catch(() => 'none');
  return `${Date.now() - start}ms ${outcome}`;
}

async function until(test, limitMs = 20_000) {
  const start = Date.now();
  while (Date.now() - start < limitMs) {
    if (await test()) return true;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  return false;
}

function watch(page, who) {
  page.on('response', (response) => {
    const { pathname } = new URL(response.url());
    if (/^\/(v1|api)\//.test(pathname) && !pathname.startsWith('/api/test-') && pathname !== '/v1/me/likes/session') {
      console.log(`api ${who} ${response.request().method()} ${pathname} ${response.status()}`);
    }
  });
  page.on('pageerror', (error) => console.log(`page error ${who}: ${String(error.message).split('\n')[0]}`));
}

export default async function walk(args) {
  await catalogueWalk(args);
  const pages = [await args.device()];
  const fresh = async () => {
    const opened = await args.device();
    pages.push(opened);
    return opened;
  };
  try {
    await journey({ ...args, page: pages[0], fresh });
  } catch (error) {
    await args.shot('walk-failed', pages.at(-1)).catch(() => {});
    for (const page of pages) {
      for (const text of await page.getByRole('alert').allInnerTexts().catch(() => [])) console.log(`page alert: ${text}`);
    }
    throw error;
  }
}

async function journey({ page: probe, origin, shot, check, fresh }) {
  const timings = [];
  const timed = async (name, action) => {
    const start = Date.now();
    const result = await action();
    timings.push(`${name} ${Date.now() - start}ms`);
    return result;
  };
  watch(probe, 'probe');
  await probe.goto(`${origin}/`, { waitUntil: 'domcontentloaded' });

  // Owner: own browser, the app's email sign-in. The invite page must work here, or this is a product bug.
  const owner = await fresh();
  watch(owner, 'owner');
  await mint(probe, OWNER_EMAIL, 'admin');
  await timed('owner-sign-in', () => signIn(owner, origin, OWNER_EMAIL));
  const ownerInvitePage = await inviteFormShown(owner, origin);
  check('owner-normal-sign-in-invite-page-works', ownerInvitePage);
  if (!ownerInvitePage) throw new Error('invite page unavailable to an owner signed in normally');

  // Probe whether the session cookie alone allows access in a separate browser.
  const ownerCookie = await session(owner);
  if (!ownerCookie) throw new Error('owner sign-in did not set a session cookie');
  await probe.context().clearCookies();
  await probe.context().addCookies([{ name: SESSION, value: ownerCookie, url: origin, secure: true }]);
  console.log(`cookie-swap probe: invite page ${(await inviteFormShown(probe, origin)) ? 'available' : 'unavailable'}`);
  await probe.context().clearCookies();

  // The hidden tester plan, with very high limits and requests on.
  await savePlan(owner, origin, { id: PLAN, priceCents: 0, streamHoursMonth: 100000, maxConcurrentStreams: 1, hidden: true, enabled: true });
  await enableRequests(owner, origin, PLAN);
  const created = (await plans(owner))?.plans?.find((plan) => plan.id === PLAN);
  check('owner-created-hidden-tester-plan', created?.hidden === true && created?.enabled === true && created?.streamHoursMonth === 100000);
  await shot('owner-plans-tester-created', owner);
  const listed = await owner.evaluate(async () => (await fetch('/v1/plans')).json().catch(() => null));
  check('tester-plan-absent-from-public-plans', Array.isArray(listed?.plans) && !listed.plans.some((plan) => plan.id === PLAN));

  // An isolated invitation for a stranger, followed through normal signup in their own browser.
  const testerEmail = mailbox('tester');
  const link = await issueInvite(owner, origin, testerEmail);
  check('owner-issued-single-invite', /#invite=/.test(link));
  const tester = await fresh();
  watch(tester, 'tester');
  await timed('tester-signup-to-account', () => signUp(tester, link, testerEmail));
  check('tester-signed-up-through-invite', Boolean(await session(tester)));
  const signedUp = await access(tester);
  shown('tester', 'after signup, before plan', signedUp);
  check('tester-cannot-request-before-plan', signedUp.requestsStatus === 200 && !signedUp.canRequest);
  timings.push(`tester-artist-page-before-plan ${await timeToAccess(tester, origin)}`);
  await shot('tester-after-signup', tester);

  // A member cannot give themselves the hidden plan or buy it.
  const selfAssign = await api(tester, 'PUT', '/v1/admin/members/plan', { email: testerEmail, planId: PLAN, endsAt: null });
  check('member-self-assignment-refused', selfAssign.status === 404);
  const checkout = await api(tester, 'POST', '/v1/billing/checkout', { planId: PLAN });
  // The preview has paid billing disabled, so the checkout route is unavailable.
  check('member-checkout-of-hidden-plan-refused', checkout.status === 404);
  console.log(`self-service refusals: assign ${selfAssign.status}, checkout ${checkout.status} ${checkout.json?.code ?? checkout.json?.error ?? ''}`);
  await open(tester, origin, '/pricing');
  check('pricing-hides-tester-plan', !(await tester.getByText(PLAN, { exact: true }).count()));
  await shot('tester-pricing-without-hidden-plan', tester);

  // Smoke uses three magic finishes, devices six and the owner one, all within the
  // ten-per-IP window. Both members enroll passkeys through the normal invite flow.
  const secondEmail = mailbox('member');
  const secondLink = await issueInvite(owner, origin, secondEmail);
  const second = await fresh();
  watch(second, 'second');
  await signUp(second, secondLink, secondEmail);
  shown('second', 'before plan', await access(second));

  // The owner assigns the tester plan to both without checkout.
  await assign(owner, origin, testerEmail);
  const assignedAt = Date.now();
  const granted = await until(async () => (await access(tester)).canRequest);
  timings.push(`assign-to-tester-request-access ${granted ? `${Date.now() - assignedAt}ms` : 'not within 20s'}`);
  await assign(owner, origin, secondEmail);
  const before = await plans(owner);
  const testerRow = before?.assignments?.find((row) => row.email === testerEmail);
  const secondRow = before?.assignments?.find((row) => row.email === secondEmail);
  check('owner-assigned-tester-plan', testerRow?.planId === PLAN && testerRow?.active === true && testerRow?.endsAt === null &&
    secondRow?.planId === PLAN && secondRow?.active === true);
  check('assignment-shows-limits-and-tracked-use', typeof testerRow?.streamSecondsMonth === 'number' && typeof testerRow?.requestsMonth === 'number' &&
    Boolean(before?.plans?.some((plan) => plan.id === PLAN && plan.streamHoursMonth === 100000)));
  await shot('owner-members-assigned', owner);

  const assigned = await access(tester);
  shown('tester', 'after assignment', assigned);
  check('tester-can-request-after-assignment', assigned.canRequest);
  check('tester-playback-after-assignment', assigned.play === 200);
  timings.push(`tester-artist-page-after-plan ${await timeToAccess(tester, origin)}`);
  const ask = tester.getByRole('button', { name: /^Request / }).first();
  if (await ask.count()) {
    await ask.click();
    check('tester-request-sent', await tester.getByText('Requested').first().waitFor({ timeout: 15_000 }).then(() => true, () => false));
  } else {
    check('tester-request-button-present', false);
  }
  await shot('tester-requested', tester);
  const used = (await plans(owner))?.assignments?.find((row) => row.email === testerEmail);
  check('tester-request-counted', used?.requestsMonth >= 1);
  console.log(`tracked use for tester: requests ${used?.requestsMonth}, stream seconds ${used?.streamSecondsMonth}`);

  // Price change: continuing members keep their price; a new assignment takes the new one.
  await savePlan(owner, origin, { id: PLAN, priceCents: 500, streamHoursMonth: 100000, maxConcurrentStreams: 1, hidden: true, enabled: true });
  const thirdEmail = mailbox('member');
  await mint(probe, thirdEmail);
  await assign(owner, origin, thirdEmail);
  const repriced = await plans(owner);
  const priceOf = (email) => repriced?.assignments?.find((row) => row.email === email)?.priceCents;
  check('continuing-tester-keeps-price', priceOf(secondEmail) === secondRow?.priceCents && priceOf(testerEmail) === testerRow?.priceCents);
  check('new-assignment-takes-new-price', priceOf(thirdEmail) === 500);
  console.log(`prices after edit: tester ${priceOf(testerEmail)}, second ${priceOf(secondEmail)}, new ${priceOf(thirdEmail)}`);
  timings.push(`second-artist-page-after-price-change ${await timeToAccess(second, origin)}`);
  await shot('owner-price-change', owner);

  // End only the tester's term.
  await open(owner, origin, '/admin/track-requests');
  await owner.getByRole('button', { name: `End term: ${testerEmail}`, exact: true }).click();
  await owner.getByRole('button', { name: `Confirm end term: ${testerEmail}`, exact: true }).click();
  const endedAt = Date.now();
  const lapsed = await until(async () => (await access(tester)).library === 402);
  timings.push(`end-to-tester-refusal ${lapsed ? `${Date.now() - endedAt}ms` : 'not within 20s'}`);
  const after = await plans(owner);
  check('tester-term-ended', after?.assignments?.find((one) => one.email === testerEmail)?.active === false);
  check('tester-plan-still-exists', Boolean(after?.plans?.some((plan) => plan.id === PLAN)));
  check('second-member-still-active', after?.assignments?.find((one) => one.email === secondEmail)?.active === true);
  await shot('owner-term-ended', owner);

  // The tester signs out and back in through the app: sign-in works, everything else is refused.
  check('ended-tester-signed-out', await signOut(tester, origin).then(() => true, () => false));
  await timed('ended-tester-sign-in', async () => {
    await tester.locator('#login-email').fill(testerEmail);
    await tester.getByRole('button', { name: 'Sign in with passkey', exact: true }).click();
    await tester.waitForURL(/\/(library|account\/billing|pricing)/, { timeout: 30_000 });
  });
  check('ended-tester-can-sign-in', Boolean(await session(tester)));
  const ended = await access(tester);
  shown('tester', 'after term ended', ended);
  check('ended-library-refused', ended.library === 402 && ended.libraryReason === 'lapsed');
  check('ended-catalogue-refused', ended.artist === 402);
  check('ended-requests-refused', !ended.canRequest);
  check('ended-playback-refused', ended.play === 402 && ended.playCode === 'subscription_required' && ended.playReason === 'lapsed');
  check('ended-saved-data-refused', (await saved(tester, 'ended tester')).every((status) => status === 402));
  check('ended-account-settings-open', (await api(tester, 'GET', '/v1/me/settings')).status === 200);
  timings.push(`ended-tester-artist-page ${await timeToAccess(tester, origin)}`);
  await shot('ended-tester-artist-refused', tester);
  await open(tester, origin, '/library');
  await shot('ended-tester-library-paywall', tester);

  // The second member keeps access in their own browser.
  const kept = await access(second);
  shown('second', 'after tester term ended', kept);
  check('second-library-open', kept.library === 200);
  check('second-catalogue-open', kept.artist === 200);
  check('second-saved-data-open', (await saved(second, 'second')).every((status) => status === 200));
  check('second-can-still-request', kept.canRequest);
  check('second-playback-still-works', kept.play === 200);
  check('play-probe-never-404', plays.length > 0 && !plays.includes(404));
  console.log(`play probe statuses: ${plays.join(' ')}`);
  timings.push(`second-artist-page-after-tester-ended ${await timeToAccess(second, origin)}`);
  await shot('second-tester-still-browsing', second);

  console.log(`timings: ${timings.join(', ')}`);
}
