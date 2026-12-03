import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { cloudflare, HEX, UUID, requireMatch, WorkerVersionRetirementError } from './production-first-launch-provider.mjs';
import { assertSmokeWindow } from './production-first-launch.mjs';
import { recoverSmokePair, runSmokePair } from './production-private-smoke.mjs';
import { measureProductionSmoke, publishProductionCompanion, waitForSmokeApiVersion } from './production-smoke-measure.mjs';
import { retireProductionSmoke } from './production-smoke-cleanup.mjs';

const env = process.env;
const signal = new AbortController();
process.on('SIGINT', () => signal.abort());
process.on('SIGTERM', () => signal.abort());
try {
  const raw = env.PRODUCTION_SMOKE_CUSTODY ?? '';
  requireMatch(raw.length > 0 && raw.length <= 16000, 'Missing protected smoke custody');
  const plan = JSON.parse(raw);
  const now = Math.floor(Date.now() / 1000);
  requireMatch(env.GITHUB_REPOSITORY === 'TogetherWeOwn/nntunev2' && env.GITHUB_REF === 'refs/heads/main' &&
    env.GITHUB_EVENT_NAME === 'workflow_dispatch' && env.GITHUB_RUN_ATTEMPT === '1' &&
    /^[0-9a-f]{40}$/.test(env.GITHUB_SHA ?? '') && env.GITHUB_SHA === env.GITHUB_WORKFLOW_SHA &&
    plan.sha === env.DEPLOY_SHA &&
    plan.account === env.CLOUDFLARE_ACCOUNT_ID && HEX.test(plan.account) &&
    HEX.test(plan.scope) && plan.scope === env.SMOKE_SCOPE &&
    Number.isSafeInteger(plan.expiresAt), 'Protected production smoke identity differs');
  const api = cloudflare(env.CLOUDFLARE_API_TOKEN);
  const cleanup = () => retireProductionSmoke(plan, env);
  if (process.argv[2] === 'disarm') {
    requireMatch(/^[1-9][0-9]*$/.test(env.PRODUCTION_SMOKE_RUN_ID ?? '') &&
      plan.failedRun === env.PRODUCTION_SMOKE_RUN_ID, 'Missing protected failed-run pin');
    await recoverSmokePair(api, plan);
    console.log('Both smoke baselines restored and owned arm versions absent.');
  } else if (process.argv[2] === 'recover') {
    await recoverSmokePair(api, plan);
    cleanup();
  } else {
    await assertSmokeWindow(api, env, plan.account);
    requireMatch(plan.expiresAt > now + 60 && plan.expiresAt <= now + 1800 && UUID.test(plan.companion) &&
      [plan.ownerSession, plan.listenerSession, plan.outsiderSession].every(
        session => /^[A-Za-z0-9_-]{1,2048}\.[A-Za-z0-9_-]{43}$/.test(session)) &&
      new Set([plan.ownerSession, plan.listenerSession, plan.outsiderSession]).size === 3,
    'Invalid active synthetic smoke custody');
    const deployments = await runSmokePair(api, plan, {
      publishCompanion: async ({ signal }) => {
        await waitForSmokeApiVersion(plan, env, plan.companionApiVersion, signal);
        await publishProductionCompanion(plan, env, signal);
      },
      measure: async ({ signal }) => {
        await waitForSmokeApiVersion(plan, env, plan.apiVersion, signal);
        await measureProductionSmoke(api, plan, env, signal);
      },
      cleanup,
    }, AbortSignal.any([signal.signal, AbortSignal.timeout((plan.expiresAt - now) * 1000 - 20_000)]));
    writeFileSync(join(env.RUNNER_TEMP, 'production-smoke-deployments.json'), JSON.stringify(deployments), { flag: 'wx' });
  }
} catch (error) {
  if (process.argv[2] === 'disarm' && error instanceof WorkerVersionRetirementError) {
    console.error(`::error::Worker ${error.target} retirement refused with HTTP ${error.status}, codes [${error.codes.join(', ')}].`);
  }
  console.error('::error::Protected production smoke or recovery refused. Reconcile synthetic custody and both Worker allocations.');
  process.exitCode = 1;
}
