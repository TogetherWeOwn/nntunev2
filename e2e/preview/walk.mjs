// Signed-in proof for a PR preview, run by deploy-test-site.yml after SMOKE PASS (see docs/ops.md, "Browser proof in CI").
// Private tester access: an invited stranger signs up normally, the owner gives them the hidden tester plan, then ends
// only their term. A second tester keeps access and their price. Timings print to the job log.

const ARTIST = '/artist/e0bd49e1-760f-58d3-920b-73e458d6fc58';
const SESSION = '__Host-nntune-session';
const PLAN = 'tester';

const mailbox = (who) => `${who}-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}@example.test`;

async function post(page, path, body) {
  return page.evaluate(async ([path, body]) => {
    const response = await fetch(path, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body), credentials: 'include' });
    let json = null;
    try { json = await response.json(); } catch {}
    return { status: response.status, json };
  }, [path, body]);
}

async function get(page, path) {
  return page.evaluate(async (path) => {
    const response = await fetch(path, { credentials: 'include' });
    let json = null;
    try { json = await response.json(); } catch {}
    return { status: response.status, json };
  }, path);
}

async function open(page, origin, path) {
  await page.goto(`${origin}${path}`, { waitUntil: 'domcontentloaded' });
  await page.locator('html[data-hydrated]').waitFor();
}

async function session(page) {
  return (await page.context().cookies()).find((cookie) => cookie.name === SESSION)?.value;
}

async function become(page, origin, value) {
  await page.context().clearCookies();
  if (value) await page.context().addCookies([{ name: SESSION, value, url: origin, secure: true }]);
}

// The preview's request owner has a fixed id, so a reused database already holds it: sign in instead.
const OWNER_EMAIL = 'preview-request-owner@example.test';

async function ownerSession(page, origin) {
  await open(page, origin, '/');
  const minted = await post(page, '/api/test-accounts', { email: OWNER_EMAIL, role: 'admin' });
  if (minted.status === 201 && typeof minted.json?.session === 'string') return minted.json.session;
  if (minted.status !== 422) throw new Error(`owner mint failed (HTTP ${minted.status})`);
  await become(page, origin, null);
  await signIn(page, origin, OWNER_EMAIL);
  return session(page);
}

async function mintMember(page) {
  const minted = await post(page, '/api/test-accounts', { email: mailbox('member') });
  if (minted.status !== 201 || typeof minted.json?.session !== 'string') throw new Error(`member mint failed (HTTP ${minted.status})`);
  return { session: minted.json.session, email: minted.json.email };
}

// The seam returns the latest code for the address, so a sign-in waits for one newer than the signup code.
async function emailCode(page, email, previous = null) {
  for (let attempt = 0; attempt < 20; attempt += 1) {
    const found = await post(page, '/api/test-codes', { email });
    const token = found.json?.magic_token;
    if (found.status === 200 && typeof token === 'string' && token !== previous) return token;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  throw new Error('no email code issued');
}

async function issueInvite(page, origin, email) {
  // The page sometimes loses its admin check while loading and asks to be reopened (a race outside this change).
  for (let attempt = 0; attempt < 3; attempt += 1) {
    await open(page, origin, '/admin/invites/issue');
    const ready = await page.locator('#invite-email').waitFor({ timeout: 10_000 }).then(() => true, () => false);
    if (ready) break;
    console.log('invite page unavailable, reopening');
  }
  await page.locator('#invite-email').fill(email);
  await page.getByRole('button', { name: 'Create invite' }).click();
  const link = await page.locator('#invite-link').inputValue();
  return link;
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

async function signIn(page, origin, email) {
  await open(page, origin, '/login');
  const previous = (await post(page, '/api/test-codes', { email })).json?.magic_token ?? null;
  await page.locator('#login-email').fill(email);
  await page.getByRole('button', { name: 'Email me a sign-in link' }).click();
  const token = await emailCode(page, email, previous);
  await open(page, origin, `/auth/magic?token=${encodeURIComponent(token)}`);
  await page.getByRole('button', { name: /sign in|continue/i }).first().click();
  await page.waitForURL(/\/library/, { timeout: 30_000 });
}

async function tick(box, want) {
  await box.waitFor();
  if ((await box.isChecked()) !== want) await box.click();
}

async function savePlan(page, origin, plan) {
  await open(page, origin, '/admin/plans');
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

async function enableRequests(page, origin, id) {
  await open(page, origin, '/admin/plans');
  const form = page.getByRole('form', { name: `Requests for ${id}` });
  await tick(form.locator(`#req-${id}-on`), true);
  await form.locator(`#req-${id}-quota`).fill('10000');
  // A reused preview database may already hold these settings; the page then keeps Save disabled.
  const save = form.getByRole('button', { name: `Save requests for ${id}` });
  if ((await save.getAttribute('aria-disabled')) === 'true') return;
  await save.click();
  await page.waitForTimeout(1500);
}

async function assign(page, origin, email) {
  await open(page, origin, '/admin/plans');
  await page.locator('#assign-email').fill(email);
  await page.locator('#assign-plan').selectOption(PLAN);
  await page.getByRole('button', { name: 'Assign plan' }).click();
  await page.getByRole('rowheader', { name: email, exact: true }).first().waitFor();
}

async function plans(page) {
  const read = await get(page, '/v1/admin/plans');
  return read.status === 200 ? read.json : null;
}

async function requestEligible(page) {
  const read = await page.evaluate(async () => {
    const bound = await (await fetch('/v1/me/likes/session', { credentials: 'include' })).json().catch(() => ({}));
    const response = await fetch('/v1/me/track-requests', { credentials: 'include', headers: { 'x-nntune-session-binding': String(bound.session_binding) } });
    return { status: response.status, json: await response.json().catch(() => null) };
  });
  if (read.status !== 200) console.log(`track-requests probe HTTP ${read.status}`);
  return read.status === 200 && read.json?.eligible === true;
}

async function playRefusal(page) {
  const played = await post(page, '/v1/plays', { track_id: 'trk_preview_probe', session_id: crypto.randomUUID() });
  return { status: played.status, code: played.json?.code ?? played.json?.error, reason: played.json?.reason };
}

export default async function walk(args) {
  try {
    await journey(args);
  } catch (error) {
    await args.shot('walk-failed').catch(() => {});
    const alerts = await args.page.getByRole('alert').allInnerTexts().catch(() => []);
    for (const text of alerts) console.log(`page alert: ${text}`);
    throw error;
  }
}

async function journey({ page, origin, shot, check }) {
  page.on('response', (response) => {
    const { pathname } = new URL(response.url());
    if (/^\/(v1|api)\//.test(pathname) && !pathname.startsWith('/api/test-')) console.log(`api ${response.request().method()} ${pathname} ${response.status()}`);
  });
  page.on('pageerror', (error) => console.log(`page error: ${String(error.message).split('\n')[0]}`));
  const timings = [];
  const time = async (name, action) => {
    const start = Date.now();
    const result = await action();
    timings.push(`${name} ${Date.now() - start}ms`);
    return result;
  };

  // Owner: create the hidden tester plan with very high limits and requests on.
  const owner = await ownerSession(page, origin);
  await become(page, origin, owner);
  await savePlan(page, origin, { id: PLAN, priceCents: 0, streamHoursMonth: 100000, maxConcurrentStreams: 1, hidden: true, enabled: true });
  await enableRequests(page, origin, PLAN);
  const created = (await plans(page))?.plans?.find((plan) => plan.id === PLAN);
  check('owner-created-hidden-tester-plan', created?.hidden === true && created?.enabled === true && created?.streamHoursMonth === 100000);
  await shot('owner-plans-tester-created');

  // Hidden from public selection.
  const publicPlans = await get(page, '/v1/plans');
  check('tester-plan-absent-from-public-plans', publicPlans.status === 200 && !publicPlans.json?.plans?.some((plan) => plan.id === PLAN));

  // An isolated invitation for a stranger, followed through normal signup with no pre-created account.
  const testerEmail = mailbox('tester');
  const link = await issueInvite(page, origin, testerEmail);
  check('owner-issued-single-invite', /#invite=/.test(link));
  await become(page, origin, null);
  await time('signup-to-account', () => signUp(page, link, testerEmail));
  const tester = await session(page);
  check('tester-signed-up-through-invite', Boolean(tester));
  check('tester-not-eligible-before-plan', !(await requestEligible(page)));
  await shot('tester-after-signup');

  // A member cannot give themselves the hidden plan.
  const selfAssign = await page.evaluate(async (email) => (await fetch('/v1/admin/members/plan', {
    method: 'PUT', headers: { 'content-type': 'application/json' }, credentials: 'include',
    body: JSON.stringify({ email, planId: 'tester', endsAt: null }),
  })).status, testerEmail);
  check('member-self-assignment-refused', selfAssign === 404);
  const checkout = await post(page, '/v1/billing/checkout', { planId: PLAN });
  check('member-checkout-of-hidden-plan-refused', checkout.status >= 400 && checkout.status !== 500);
  await open(page, origin, '/pricing');
  check('pricing-hides-tester-plan', !(await page.getByText(PLAN, { exact: true }).count()));
  await shot('tester-pricing-without-hidden-plan');

  // Second member, then the owner assigns the tester plan to both without checkout.
  await become(page, origin, owner);
  const second = await mintMember(page);
  await assign(page, origin, testerEmail);
  const assignedAt = Date.now();
  await assign(page, origin, second.email);
  const before = await plans(page);
  const testerRow = before?.assignments?.find((row) => row.email === testerEmail);
  const secondRow = before?.assignments?.find((row) => row.email === second.email);
  check('owner-assigned-tester-plan', testerRow?.planId === PLAN && testerRow?.active === true && testerRow?.endsAt === null);
  check('assignment-shows-tracked-use', typeof testerRow?.streamSecondsMonth === 'number' && typeof testerRow?.requestsMonth === 'number');
  await shot('owner-members-assigned');

  await become(page, origin, tester);
  const eligible = await requestEligible(page);
  timings.push(`assign-to-access ${Date.now() - assignedAt}ms`);
  check('tester-can-request-after-assignment', eligible);
  await open(page, origin, ARTIST);
  const ask = page.getByRole('button', { name: /^Request / }).first();
  if (await ask.count()) {
    await ask.click();
    check('tester-request-sent', await page.getByText('Requested').first().waitFor({ timeout: 15_000 }).then(() => true, () => false));
  } else {
    check('tester-request-button-present', false);
  }
  await shot('tester-requested');
  await become(page, origin, owner);
  const used = (await plans(page))?.assignments?.find((row) => row.email === testerEmail);
  check('tester-request-counted', used?.requestsMonth >= 1);

  // Price change: continuing members keep their price; a new assignment takes the new one.
  await savePlan(page, origin, { id: PLAN, priceCents: 500, streamHoursMonth: 100000, maxConcurrentStreams: 1, hidden: true, enabled: true });
  const third = await mintMember(page);
  await assign(page, origin, third.email);
  const repriced = await plans(page);
  check('continuing-tester-keeps-price', repriced?.assignments?.find((row) => row.email === second.email)?.priceCents === secondRow?.priceCents);
  check('new-assignment-takes-new-price', repriced?.assignments?.find((row) => row.email === third.email)?.priceCents === 500);
  await shot('owner-price-change');

  // End only the first tester's term.
  await open(page, origin, '/admin/plans');
  await page.getByRole('button', { name: `End term: ${testerEmail}`, exact: true }).click();
  await page.getByRole('button', { name: `Confirm end term: ${testerEmail}`, exact: true }).click();
  await page.waitForTimeout(1500);
  const endedAt = Date.now();
  const after = await plans(page);
  check('tester-term-ended', after?.assignments?.find((one) => one.email === testerEmail)?.active === false);
  check('tester-plan-still-exists', after?.plans?.some((plan) => plan.id === PLAN));
  check('second-member-still-active', after?.assignments?.find((one) => one.email === second.email)?.active === true);
  await shot('owner-term-ended');

  // Ended tester: a fresh sign-in works, everything else is refused.
  await become(page, origin, null);
  await time('ended-sign-in', () => signIn(page, origin, testerEmail));
  const library = await get(page, '/v1/library');
  timings.push(`end-to-refusal ${Date.now() - endedAt}ms`);
  check('ended-library-refused', library.status === 402 && library.json?.reason === 'lapsed');
  check('ended-catalogue-refused', (await get(page, `/v1${ARTIST.replace('/artist/', '/artists/')}`)).status === 402);
  check('ended-requests-refused', !(await requestEligible(page)));
  const endedPlay = await playRefusal(page);
  check('ended-playback-refused', endedPlay.status === 402 || endedPlay.status === 403);
  await open(page, origin, '/library');
  await shot('ended-tester-library-paywall');
  await open(page, origin, '/account/billing');
  await shot('ended-tester-billing');

  // Second tester keeps access.
  await become(page, origin, second.session);
  check('second-library-open', (await get(page, '/v1/library')).status === 200);
  check('second-can-still-request', await requestEligible(page));
  const secondPlay = await playRefusal(page);
  check('second-playback-not-refused-for-access', secondPlay.status !== 402 && secondPlay.code !== 'subscription_required');
  await open(page, origin, ARTIST);
  await shot('second-tester-still-browsing');

  console.log(`timings: ${timings.join(', ')}; ended play ${endedPlay.status} ${endedPlay.code ?? ''} ${endedPlay.reason ?? ''}; second play ${secondPlay.status} ${secondPlay.code ?? ''}`);
}
