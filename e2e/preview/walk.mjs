// Signed-in proof for a PR preview, run by deploy-test-site.yml after SMOKE PASS (docs/ops.md, "Browser proof in CI").
// Invited stranger, owner-assigned hidden plan, requests on phone and desktop, then only one tester's term ends.
// Armed storage adds storage-proof.mjs before the term ends: check 1 a fulfilled request, check 2 an uploaded album.
// Each identity has its own browser; timings, hashes and access snapshots print to the job log.

import albumUploadMember from './album-upload-member.mjs';
import requestSurfaces from './request-surfaces.mjs';
import { armed, proveStorage, requestMusic } from './storage-proof.mjs';

const ARTIST_ID = 'e0bd49e1-760f-58d3-920b-73e458d6fc58';
const ARTIST = `/artist/${ARTIST_ID}`;
// Recording "Dawn" in the synthetic preview catalogue (.github/scripts/site_catalogue.py).
const TRACK_ID = 'a1d65a6b-1a2f-587b-83f9-54db42c3e403';
// Album group "Second Tide" in the same catalogue (request-surfaces.mjs derives it the same way).
const SECOND_TIDE = '8aad2db1-ca1a-59eb-bcfd-c4107b38ec06';
const PHONE = { width: 390, height: 844 };
const DESKTOP = { width: 1280, height: 900 };
const plays = [];
// With storage armed, the access probe plays a published track; before the first publication it only records.
let probeTrack = TRACK_ID;
let published = false;
const SESSION = '__Host-nntune-session';
const PLAN = 'tester';
// The preview's request owner has a fixed id, so a reused database already holds it.
const OWNER_EMAIL = 'preview-request-owner@example.test';
// The API's answer to a signed-in member that armed private listening does not admit.
const REFUSAL = 'private listening access required';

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
  const extra = armed() && path === '/v1/plays' ? { 'x-nntune-browser-playback': '1' } : null;
  return page.evaluate(async ([method, path, body, extra]) => {
    const headers = { 'content-type': 'application/json' };
    if (extra) Object.assign(headers, extra);
    let bindingStatus = null;
    if (path.startsWith('/v1/admin/') || path === '/v1/me/track-requests' || path === '/v1/plays') {
      const bound = await fetch('/v1/me/likes/session', { credentials: 'include' });
      bindingStatus = bound.status;
      const binding = (await bound.json().catch(() => ({})))?.session_binding;
      if (typeof binding === 'string') headers['x-nntune-session-binding'] = binding;
    }
    const response = await fetch(path, { method, headers, credentials: 'include', ...(body && { body: JSON.stringify(body) }) });
    let json = null;
    try { json = await response.json(); } catch {}
    return { status: response.status, json, bindingStatus };
  }, [method, path, body ?? null, extra]);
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
async function access(page, record = true) {
  const library = await api(page, 'GET', '/v1/library');
  const artist = await api(page, 'GET', `/v1/artists/${ARTIST_ID}`);
  const requests = await api(page, 'GET', '/v1/me/track-requests');
  // Paid-mode play issue: browser playback answers 404 whenever private listening is off.
  const play = await api(page, 'POST', '/v1/plays', { track_id: probeTrack, session_id: crypto.randomUUID(), takeover: true });
  if (record && (!armed() || published)) plays.push(play.status);
  return {
    library: library.status, libraryReason: library.json?.reason, artist: artist.status, artistMessage: artist.json?.message,
    canRequest: requests.status === 200 && requests.json?.eligible === true, requestsStatus: requests.status,
    play: play.status, playCode: play.json?.code ?? play.json?.error, playReason: play.json?.reason,
  };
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

const STORAGE_STEPS = [
  'check 1 first FLAC publication and playback',
  'check 2 manual upload, completion against the original request and phone playback',
  'served-media hash against the source hash',
  'play and seek on phone and desktop',
];

export default async function walk(args) {
  const pages = [args.page];
  const fresh = async () => {
    const opened = await args.fresh();
    pages.push(opened);
    return opened;
  };
  try {
    // B's request surfaces and D's album upload refusal use the minted member's session, which the journey clears.
    // Armed, that member holds no plan, so the catalogue refuses it and B's surfaces run later as a plan holder.
    if (armed()) {
      await open(args.page, args.origin, '/');
      const refused = await api(args.page, 'GET', `/v1/artists/${ARTIST_ID}`);
      args.check('member-without-plan-catalogue-refused', refused.status === 403 && refused.json?.message === REFUSAL);
    } else {
      await requestSurfaces(args);
    }
    await albumUploadMember(args);
    await journey({ ...args, fresh });
    // Publication, FLAC playback, seek and the served-media hash need the preview storage credential.
    if (!armed()) {
      const storage = process.env.PREVIEW_STORAGE || 'blocked: no preview storage credential';
      for (const step of STORAGE_STEPS) console.log(`${storage}: ${step}`);
    }
  } catch (error) {
    await args.shot('walk-failed', pages.at(-1)).catch(() => {});
    for (const page of pages) {
      for (const text of await page.getByRole('alert').allInnerTexts().catch(() => [])) console.log(`page alert: ${text}`);
    }
    throw error;
  }
}

async function journey({ page: probe, origin, shot, check, fresh }) {
  const ARMED = armed();
  const h = { api, open, until, plans, PHONE, DESKTOP };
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

  // The earlier walk's shape, logged for comparison: the owner signs in, then the cookie is put back in place.
  await probe.context().clearCookies();
  await signIn(probe, origin, OWNER_EMAIL);
  const ownerCookie = await session(probe);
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
  // Armed, the owner's cohort invite itself admits the tester to the catalogue; requests still need the plan.
  if (ARMED) check('tester-invited-catalogue-open-before-plan', signedUp.artist === 200);
  timings.push(`tester-artist-page-before-plan ${await timeToAccess(tester, origin)}`);
  await shot('tester-after-signup', tester);

  // A member cannot give themselves the hidden plan or buy it.
  const selfAssign = await api(tester, 'PUT', '/v1/admin/members/plan', { email: testerEmail, planId: PLAN, endsAt: null });
  check('member-self-assignment-refused', selfAssign.status === 404);
  const checkout = await api(tester, 'POST', '/v1/billing/checkout', { planId: PLAN });
  check('member-checkout-of-hidden-plan-refused', checkout.status >= 400 && checkout.status !== 500);
  console.log(`self-service refusals: assign ${selfAssign.status}, checkout ${checkout.status} ${checkout.json?.code ?? checkout.json?.error ?? ''}`);
  await open(tester, origin, '/pricing');
  check('pricing-hides-tester-plan', !(await tester.getByText(PLAN, { exact: true }).count()));
  await shot('tester-pricing-without-hidden-plan', tester);

  // A second member in their own browser.
  const secondEmail = mailbox('member');
  await mint(probe, secondEmail);
  const second = await fresh();
  watch(second, 'second');
  await signIn(second, origin, secondEmail);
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
  if (ARMED) {
    check('tester-catalogue-open-after-plan', assigned.artist === 200);
    // B's surfaces need catalogue access, so armed they run as one more member holding the plan, in their own browser.
    const surfacesEmail = mailbox('member');
    await mint(probe, surfacesEmail);
    await assign(owner, origin, surfacesEmail);
    const surfaces = await fresh();
    watch(surfaces, 'surfaces');
    await signIn(surfaces, origin, surfacesEmail);
    await requestSurfaces({ page: surfaces, origin, check, shot: (name, from = surfaces) => shot(name, from) });
  }
  // Armed, nothing is published yet, so playback is proved after check 1 instead.
  if (!ARMED) check('tester-playback-after-assignment', assigned.play === 200);
  timings.push(`tester-artist-page-after-plan ${await timeToAccess(tester, origin)}`);
  // The first request is made on a phone-sized screen, timed from click to "Requested".
  await tester.setViewportSize(PHONE);
  const ask = tester.getByRole('button', { name: /^Request / }).first();
  if (await ask.count()) {
    const asked = Date.now();
    await ask.click();
    const sent = await tester.getByText('Requested').first().waitFor({ timeout: 15_000 }).then(() => true, () => false);
    console.log(`ack-ms phone-song ${Date.now() - asked} ${sent ? 'requested' : 'no-acknowledgement'}`);
    check('tester-request-sent', sent);
  } else {
    check('tester-request-button-present', false);
  }
  await shot('tester-requested', tester);

  // A different album, asked for on a desktop-sized screen.
  await tester.setViewportSize(DESKTOP);
  await open(tester, origin, `/album/${SECOND_TIDE}`);
  const album = tester.getByRole('button', { name: /^Request Second Tide/ }).first();
  const albumAsked = await album.waitFor({ timeout: 15_000 }).then(() => true, () => false);
  if (albumAsked) {
    const asked = Date.now();
    await album.click();
    const sent = await tester.getByRole('main').getByText('Requested').first().waitFor({ timeout: 15_000 }).then(() => true, () => false);
    console.log(`ack-ms desktop-album ${Date.now() - asked} ${sent ? 'requested' : 'no-acknowledgement'}`);
    check('tester-album-request-sent', sent);
  } else {
    check('tester-album-request-button-present', false);
  }
  await shot('tester-album-requested', tester);
  console.log(`playable tracks on the album page: ${await tester.getByRole('button', { name: /^Play / }).count()}`);
  // Both storage requests go in now, so one source tick covers them while the walk does its other steps.
  const asked = ARMED ? await requestMusic({ tester, origin, check, shot, h }) : null;
  if (asked) asked.testerEmail = testerEmail;

  // The listener returns to their own requests and reads each one's status, on both screens, with no new search.
  const mine = await api(tester, 'GET', '/v1/me/track-requests');
  const rows = mine.json?.requests ?? [];
  for (const row of rows) console.log(`listener request ${row.id} ${row.kind} "${row.title}" status ${row.status} progress ${row.progress ?? '-'} fulfilment ${row.fulfilment?.state ?? '-'}`);
  check('listener-has-song-and-album-requests', rows.some((row) => row.kind === 'recording') && rows.some((row) => row.kind === 'release'));
  for (const [name, size] of [['phone', PHONE], ['desktop', DESKTOP]]) {
    await tester.setViewportSize(size);
    await open(tester, origin, '/requests');
    const listed = await tester.getByRole('main').getByText('Second Tide').first().waitFor({ timeout: 15_000 }).then(() => true, () => false);
    check(`listener-status-page-${name}`, listed);
    await shot(`listener-requests-${name}`, tester);
  }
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

  if (ARMED) {
    await proveStorage({ owner, tester, origin, check, shot, h, asked, setProbe: (trackId) => { probeTrack = trackId; published = true; } });
  }

  // End only the tester's term.
  await open(owner, origin, '/admin/track-requests');
  await owner.getByRole('button', { name: `End term: ${testerEmail}`, exact: true }).click();
  await owner.getByRole('button', { name: `Confirm end term: ${testerEmail}`, exact: true }).click();
  const endedAt = Date.now();
  // With private listening armed the tester's library answer differs, so the refusal to watch is playback.
  const lapsed = await until(async () => { const seen = await access(tester, false); return ARMED ? seen.play >= 400 && seen.play < 500 : seen.library === 402; });
  timings.push(`end-to-tester-refusal ${lapsed ? `${Date.now() - endedAt}ms` : 'not within 20s'}`);
  const after = await plans(owner);
  check('tester-term-ended', after?.assignments?.find((one) => one.email === testerEmail)?.active === false);
  check('tester-plan-still-exists', Boolean(after?.plans?.some((plan) => plan.id === PLAN)));
  check('second-member-still-active', after?.assignments?.find((one) => one.email === secondEmail)?.active === true);
  await shot('owner-term-ended', owner);

  // The tester signs out and back in through the app: sign-in works, everything else is refused.
  check('ended-tester-signed-out', await signOut(tester, origin).then(() => true, () => false));
  await timed('ended-tester-sign-in', () => signIn(tester, origin, testerEmail));
  check('ended-tester-can-sign-in', Boolean(await session(tester)));
  const ended = await access(tester, false);
  shown('tester', 'after term ended', ended);
  check('ended-requests-refused', !ended.canRequest);
  if (ARMED) {
    // The same refusals, read from what armed storage answers: new playback is denied with a client error.
    check('ended-playback-refused', ended.play >= 400 && ended.play < 500);
    check('ended-catalogue-refused', ended.artist === 403 && ended.artistMessage === REFUSAL);
    timings.push(`ended-tester-artist-page ${await timeToAccess(tester, origin)}`);
  } else {
    check('ended-library-refused', ended.library === 402 && ended.libraryReason === 'lapsed');
    check('ended-catalogue-refused', ended.artist === 402);
    check('ended-playback-refused', ended.play === 402 && ended.playCode === 'subscription_required' && ended.playReason === 'lapsed');
    timings.push(`ended-tester-artist-page ${await timeToAccess(tester, origin)}`);
    check('ended-artist-page-says-lapsed', await tester.getByRole('heading', { level: 1, name: 'Your subscription has lapsed' })
      .waitFor({ timeout: 10_000 }).then(() => true, () => false));
  }
  await shot('ended-tester-artist-refused', tester);
  await open(tester, origin, '/library');
  await shot('ended-tester-library-paywall', tester);

  // The second member keeps access in their own browser.
  const kept = await access(second);
  shown('second', 'after tester term ended', kept);
  if (!ARMED) check('second-library-open', kept.library === 200);
  check('second-catalogue-open', kept.artist === 200);
  check('second-can-still-request', kept.canRequest);
  check('second-playback-still-works', kept.play === 200);
  check('play-probe-never-404', plays.length > 0 && !plays.includes(404));
  console.log(`play probe statuses: ${plays.join(' ')}`);
  timings.push(`second-artist-page-after-tester-ended ${await timeToAccess(second, origin)}`);
  await shot('second-tester-still-browsing', second);

  console.log(`timings: ${timings.join(', ')}`);
}
