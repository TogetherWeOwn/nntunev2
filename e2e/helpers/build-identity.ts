const SHA40 = /^[0-9a-f]{40}$/;

export function expectedPromotionSha(context: string): string {
  const raw = (process.env.EXPECTED_BUILD_SHA || '').trim();
  if (!raw) {
    throw new Error(
      `[${context}] build identity has no expected SHA: EXPECTED_BUILD_SHA is not set. ` +
        'The journey must receive the SHA the deployed target is expected to serve ' +
        '— refusing to pass without it. See e2e/README.md.',
    );
  }
  if (!SHA40.test(raw)) {
    throw new Error(
      `[${context}] build identity expected SHA is malformed: EXPECTED_BUILD_SHA must be ` +
        'a 40-char lowercase hex commit SHA. See e2e/README.md.',
    );
  }
  return raw;
}

export function extractDeployedSha(bodyText: string, context: string): string {
  let parsed: unknown;
  try {
    parsed = JSON.parse(bodyText) as unknown;
  } catch {
    throw new Error(
      `[${context}] build identity body is not JSON (${bodyText.length} chars received): ` +
        'expected exactly { sha } from GET /api/build. See e2e/README.md.',
    );
  }
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
    throw new Error(
      `[${context}] build identity body is not a JSON object: expected exactly ` +
        '{ sha } from GET /api/build. See e2e/README.md.',
    );
  }
  const keys = Object.keys(parsed as Record<string, unknown>).sort();
  if (keys.length !== 1 || keys[0] !== 'sha') {
    throw new Error(
      `[${context}] build identity body must carry exactly { sha } from GET /api/build, ` +
        `got keys: ${keys.join(', ') || '(empty)'}. ` +
        'If the web card reshaped the surface, update the surface + this spec together.',
    );
  }
  const sha = (parsed as Record<string, unknown>).sha;
  if (typeof sha !== 'string' || sha.length === 0) {
    throw new Error(
      `[${context}] build identity sha is missing: expected a 40-hex SHA or the explicit ` +
        'string "unknown" under { sha } from GET /api/build. See e2e/README.md.',
    );
  }
  return sha;
}

export function assertDeployedBuildMatchesPromotion(
  deployedSha: string,
  expectedSha: string,
  context: string,
): void {
  if (!SHA40.test(expectedSha)) {
    throw new Error(
      `[${context}] build identity promotion SHA is malformed: expected a 40-char ` +
        'lowercase hex commit SHA from EXPECTED_BUILD_SHA. See e2e/README.md.',
    );
  }
  if (deployedSha === 'unknown') {
    throw new Error(
      `[${context}] build identity is unknown: GET /api/build reported the explicit ` +
        `"unknown" identity instead of the promotion SHA ${expectedSha}. ` +
        'The staging build carried no baked SHA — refusing to claim same-build evidence. ' +
        'See e2e/README.md.',
    );
  }
  if (!SHA40.test(deployedSha)) {
    throw new Error(
      `[${context}] build identity is malformed: GET /api/build reported a sha that is ` +
        'neither 40-hex nor the explicit "unknown" string. ' +
        `Promotion SHA ${expectedSha}. See e2e/README.md.`,
    );
  }
  if (deployedSha !== expectedSha) {
    throw new Error(
      `[${context}] build identity mismatch: deployed build ${deployedSha} does not match ` +
        `the promotion SHA ${expectedSha} from the push-triggered deploy run. ` +
        'Staging is serving a stale or foreign build — refusing to claim same-build evidence. ' +
        'See e2e/README.md.',
    );
  }
}

export function apiDeployOutcome(): string {
  return (process.env.API_DEPLOY_OUTCOME || '').trim();
}

const API_NOT_REDEPLOYED: ReadonlySet<string> = new Set(['skipped', 'unconfigured']);

export function extractApiBuildSha(bodyText: string, context: string): string | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(bodyText) as unknown;
  } catch {
    throw new Error(
      `[${context}] API build identity body is not JSON (${bodyText.length} chars received): ` +
        'expected exactly { ok, build_sha } from GET /healthz. See e2e/README.md.',
    );
  }
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
    throw new Error(
      `[${context}] API build identity body is not a JSON object: expected exactly ` +
        '{ ok, build_sha } from GET /healthz. See e2e/README.md.',
    );
  }
  const body = parsed as Record<string, unknown>;
  const keys = Object.keys(body).sort();
  if (body.ok !== true) {
    throw new Error(`[${context}] API GET /healthz did not confirm ok:true. See e2e/README.md.`);
  }
  if (keys.length === 1) return null;
  if (keys.length !== 2 || keys[1] !== 'ok' || keys[0] !== 'build_sha') {
    throw new Error(
      `[${context}] API build identity body must carry exactly { ok, build_sha } from ` +
        `GET /healthz, got keys: ${keys.join(', ')}. See e2e/README.md.`,
    );
  }
  if (typeof body.build_sha !== 'string' || body.build_sha.length === 0) {
    throw new Error(
      `[${context}] API build identity build_sha is missing: expected a 40-hex SHA or ` +
        '"unknown" from GET /healthz. See e2e/README.md.',
    );
  }
  return body.build_sha;
}

export function assertApiBuildMatchesPromotion(
  apiSha: string | null,
  expectedSha: string,
  outcome: string,
  context: string,
): { sameBuild: boolean; note: string } {
  const shown = apiSha ?? '(absent)';
  if (API_NOT_REDEPLOYED.has(outcome)) {
    return {
      sameBuild: false,
      note:
        `staging-api ${outcome} this run: the API was not redeployed and serves ${shown} ` +
        `(promotion SHA ${expectedSha}); a difference is legitimate. ` +
        'web=API=head is NOT claimed for this run.',
    };
  }
  if (outcome !== '' && outcome !== 'deployed') {
    throw new Error(
      `[${context}] API build identity cannot be claimed: staging-api outcome is ` +
        `"${outcome}" (expected deployed, skipped or unconfigured). See e2e/README.md.`,
    );
  }
  const unwired =
    outcome === ''
      ? ' API_DEPLOY_OUTCOME is not set, so the API is held to the promotion SHA; if ' +
        'staging-api did not deploy this run, set API_DEPLOY_OUTCOME when running this journey.'
      : '';
  if (apiSha === null) {
    throw new Error(
      `[${context}] API build identity is absent: GET /healthz carries no build_sha ` +
        `(an API build that predates identity reporting), promotion SHA ${expectedSha}.` +
        `${unwired} See e2e/README.md.`,
    );
  }
  if (apiSha === 'unknown') {
    throw new Error(
      `[${context}] API build identity is unknown: GET /healthz reported "unknown" instead ` +
        `of the promotion SHA ${expectedSha} (BUILD_SHA var not set on the Worker).` +
        `${unwired} See e2e/README.md.`,
    );
  }
  if (!SHA40.test(apiSha)) {
    throw new Error(
      `[${context}] API build identity is malformed: GET /healthz reported a build_sha that ` +
        `is neither 40-hex nor "unknown". Promotion SHA ${expectedSha}.${unwired} See e2e/README.md.`,
    );
  }
  if (apiSha !== expectedSha) {
    throw new Error(
      `[${context}] API build identity mismatch: API build ${apiSha} does not match the ` +
        `promotion SHA ${expectedSha} from the push-triggered deploy run.${unwired} ` +
        'See e2e/README.md.',
    );
  }
  return { sameBuild: true, note: '' };
}

export function resolveApiIdentity(
  status: number,
  bodyText: string,
  expectedSha: string,
  outcome: string,
  context: string,
): { apiSha: string | null; sameBuild: boolean; note: string } {
  if (status !== 200 && API_NOT_REDEPLOYED.has(outcome)) {
    return {
      apiSha: null,
      sameBuild: false,
      note:
        `staging-api ${outcome} this run: API GET /healthz answered HTTP ${status}, ` +
        `so no API identity is available (promotion SHA ${expectedSha}). ` +
        'web=API=head is NOT claimed for this run.',
    };
  }
  if (status !== 200) {
    throw new Error(
      `[${context}] API build identity request failed: expected HTTP 200 from GET /healthz, ` +
        `got HTTP ${status} (body ${bodyText.length} chars, promotion SHA ${expectedSha}). ` +
        'See e2e/README.md.',
    );
  }
  const apiSha = extractApiBuildSha(bodyText, context);
  return { apiSha, ...assertApiBuildMatchesPromotion(apiSha, expectedSha, outcome, context) };
}
