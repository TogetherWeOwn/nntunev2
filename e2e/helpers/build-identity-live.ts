import { test, type APIRequestContext } from '@playwright/test';
import { API } from './contract.js';
import { accessHeaders, assertNoAccessWall } from './access.js';
import { apiGet } from './accounts.js';
import {
  apiDeployOutcome,
  assertDeployedBuildMatchesPromotion,
  expectedPromotionSha,
  extractDeployedSha,
  resolveApiIdentity,
} from './build-identity.js';

export async function assertServingBuildMatchesPromotion(
  request: APIRequestContext,
  baseURL: string,
  context: string,
  log: (message: string) => void = console.log,
): Promise<string> {
  const expected = expectedPromotionSha(context);
  const res = await apiGet(request, `${baseURL}${API.build}`, accessHeaders(), context);
  const bodyText = await res.text().catch(() => '');
  assertNoAccessWall(
    { status: res.status(), headers: res.headers(), bodyText, url: `${baseURL}${API.build}` },
    context,
  );
  if (res.status() !== 200) {
    throw new Error(
      `[${context}] build identity request failed: expected HTTP 200 from GET /api/build, ` +
        `got HTTP ${res.status()} (body ${bodyText.length} chars, ` +
        `promotion SHA ${expected}). See e2e/README.md.`,
    );
  }
  const deployed = extractDeployedSha(bodyText, context);
  assertDeployedBuildMatchesPromotion(deployed, expected, context);

  const apiUrl = `${baseURL}${API.healthz}`;
  const apiRes = await apiGet(request, apiUrl, accessHeaders(), context);
  const apiBody = await apiRes.text().catch(() => '');
  assertNoAccessWall(
    { status: apiRes.status(), headers: apiRes.headers(), bodyText: apiBody, url: apiUrl },
    context,
  );
  const outcome = apiDeployOutcome();
  log(
    `[${context}] build identity: web=${deployed} head=${expected} ` +
      `staging-api=${outcome || '(not provided)'}`,
  );
  const verdict = resolveApiIdentity(apiRes.status(), apiBody, expected, outcome, context);
  log(
    `[${context}] build identity: web=${deployed} api=${verdict.apiSha ?? '(absent)'} ` +
      `head=${expected}`,
  );
  if (verdict.sameBuild) {
    if (context === 'build-identity' || context === 'build-identity-final') {
      test.info().annotations.push({
        type: 'candidate-identity',
        description: JSON.stringify({
          phase: context,
          web: deployed,
          api: verdict.apiSha,
          expected,
          observed_at: new Date().toISOString(),
        }),
      });
    }
    log(`[${context}] build identity: web = API = head = ${expected}`);
  } else {
    log(`[${context}] build identity: ${verdict.note}`);
    test.info().annotations.push({ type: 'api-not-redeployed', description: verdict.note });
  }
  return deployed;
}
