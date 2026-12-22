import { test, expect, type APIRequestContext } from '@playwright/test';
import { stagingBaseUrl } from '../helpers/access.js';
import { assertServingBuildMatchesPromotion } from '../helpers/build-identity-live.js';
import {
  assertApiBuildMatchesPromotion,
  assertDeployedBuildMatchesPromotion,
  expectedPromotionSha,
  extractApiBuildSha,
  extractDeployedSha,
  resolveApiIdentity,
} from '../helpers/build-identity.js';

test.describe('build identity assertion (offline fixtures)', () => {
  const DEPLOYED = 'a'.repeat(40);
  const PROMOTION = 'a'.repeat(40);
  const OTHER = 'b'.repeat(40);

  test('matching 40-hex SHAs pass', () => {
    expect(() =>
      assertDeployedBuildMatchesPromotion(DEPLOYED, PROMOTION, 'build-identity'),
    ).not.toThrow();
  });

  test('mismatch fails naming the build identity gap', () => {
    expect(() =>
      assertDeployedBuildMatchesPromotion(OTHER, PROMOTION, 'build-identity'),
    ).toThrow(/\[build-identity\].*build identity mismatch/);
  });

  test('mismatch names both SHAs (public commit SHAs, never secrets)', () => {
    let message = '';
    try {
      assertDeployedBuildMatchesPromotion(OTHER, PROMOTION, 'build-identity');
    } catch (error) {
      message = error instanceof Error ? error.message : String(error);
    }
    expect(message).toContain(OTHER);
    expect(message).toContain(PROMOTION);
  });

  test('unknown deployed identity fails naming unknown', () => {
    expect(() =>
      assertDeployedBuildMatchesPromotion('unknown', PROMOTION, 'build-identity'),
    ).toThrow(/\[build-identity\].*unknown/);
  });

  test('malformed deployed sha fails naming the build identity gap', () => {
    expect(() =>
      assertDeployedBuildMatchesPromotion('not-a-sha', PROMOTION, 'build-identity'),
    ).toThrow(/\[build-identity\].*build identity is malformed/);
  });

  test('malformed promotion SHA fails naming EXPECTED_BUILD_SHA', () => {
    expect(() =>
      assertDeployedBuildMatchesPromotion(DEPLOYED, 'not-a-sha', 'build-identity'),
    ).toThrow(/EXPECTED_BUILD_SHA/);
  });

  test('missing promotion SHA fails naming EXPECTED_BUILD_SHA', () => {
    const saved = process.env.EXPECTED_BUILD_SHA;
    delete process.env.EXPECTED_BUILD_SHA;
    try {
      expect(() => expectedPromotionSha('build-identity')).toThrow(/EXPECTED_BUILD_SHA/);
    } finally {
      if (saved !== undefined) process.env.EXPECTED_BUILD_SHA = saved;
    }
  });

  test('malformed promotion env fails naming EXPECTED_BUILD_SHA', () => {
    const saved = process.env.EXPECTED_BUILD_SHA;
    process.env.EXPECTED_BUILD_SHA = 'not-a-sha';
    try {
      expect(() => expectedPromotionSha('build-identity')).toThrow(/EXPECTED_BUILD_SHA/);
    } finally {
      if (saved !== undefined) process.env.EXPECTED_BUILD_SHA = saved;
      else delete process.env.EXPECTED_BUILD_SHA;
    }
  });

  test('valid promotion env is returned verbatim', () => {
    const saved = process.env.EXPECTED_BUILD_SHA;
    process.env.EXPECTED_BUILD_SHA = PROMOTION;
    try {
      expect(expectedPromotionSha('build-identity')).toBe(PROMOTION);
    } finally {
      if (saved !== undefined) process.env.EXPECTED_BUILD_SHA = saved;
      else delete process.env.EXPECTED_BUILD_SHA;
    }
  });

  test('valid build body extracts the sha', () => {
    expect(extractDeployedSha(`{"sha":"${DEPLOYED}"}`, 'build-identity')).toBe(DEPLOYED);
  });

  test('unknown build body extracts unknown (the verdict fails it, not the parser)', () => {
    expect(extractDeployedSha('{"sha":"unknown"}', 'build-identity')).toBe('unknown');
  });

  test('non-JSON build body fails naming the build identity gap', () => {
    expect(() => extractDeployedSha('not json', 'build-identity')).toThrow(
      /\[build-identity\].*build identity body is not JSON/,
    );
  });

  test('build body with extra keys fails naming the keys', () => {
    expect(() =>
      extractDeployedSha(`{"sha":"${DEPLOYED}","version":"1.0.0"}`, 'build-identity'),
    ).toThrow(/exactly \{ sha \}/);
  });

  test('build body with a missing sha fails naming the gap', () => {
    expect(() => extractDeployedSha('{}', 'build-identity')).toThrow(
      /\[build-identity\].*exactly \{ sha \}/,
    );
  });

  test('failure messages name the caller context', () => {
    expect(() =>
      assertDeployedBuildMatchesPromotion(OTHER, PROMOTION, 'build-identity'),
    ).toThrow(/\[build-identity\]/);
    expect(() => extractDeployedSha('{}', 'build-identity')).toThrow(/\[build-identity\]/);
  });
});

test.describe('API build identity assertion (offline fixtures)', () => {
  const HEAD = 'a'.repeat(40);
  const OLD = 'b'.repeat(40);

  test('healthz body with build_sha extracts it', () => {
    expect(extractApiBuildSha(`{"ok":true,"build_sha":"${HEAD}"}`, 'api')).toBe(HEAD);
  });

  test('pre-identity healthz body {ok:true} extracts null', () => {
    expect(extractApiBuildSha('{"ok":true}', 'api')).toBeNull();
  });

  test('healthz body with extra keys or without ok:true fails', () => {
    expect(() => extractApiBuildSha(`{"ok":true,"build_sha":"${HEAD}","x":1}`, 'api')).toThrow(
      /exactly \{ ok, build_sha \}/,
    );
    expect(() => extractApiBuildSha(`{"ok":false,"build_sha":"${HEAD}"}`, 'api')).toThrow(/ok:true/);
    expect(() => extractApiBuildSha('nope', 'api')).toThrow(/not JSON/);
  });

  for (const outcome of ['deployed', '']) {
    test(`staging-api "${outcome}": equal SHA is web = API = head`, () => {
      expect(assertApiBuildMatchesPromotion(HEAD, HEAD, outcome, 'api').sameBuild).toBe(true);
    });

    test(`staging-api "${outcome}": mismatch, unknown and absent fail by name`, () => {
      expect(() => assertApiBuildMatchesPromotion(OLD, HEAD, outcome, 'api')).toThrow(
        /\[api\] API build identity mismatch/,
      );
      expect(() => assertApiBuildMatchesPromotion('unknown', HEAD, outcome, 'api')).toThrow(
        /API build identity is unknown/,
      );
      expect(() => assertApiBuildMatchesPromotion(null, HEAD, outcome, 'api')).toThrow(
        /API build identity is absent/,
      );
      expect(() => assertApiBuildMatchesPromotion('nope', HEAD, outcome, 'api')).toThrow(
        /API build identity is malformed/,
      );
    });
  }

  test('unwired outcome names API_DEPLOY_OUTCOME on mismatch', () => {
    expect(() => assertApiBuildMatchesPromotion(OLD, HEAD, '', 'api')).toThrow(/API_DEPLOY_OUTCOME/);
  });

  for (const outcome of ['skipped', 'unconfigured']) {
    test(`staging-api "${outcome}": differing API SHA is stated, not claimed`, () => {
      const verdict = assertApiBuildMatchesPromotion(OLD, HEAD, outcome, 'api');
      expect(verdict.sameBuild).toBe(false);
      expect(verdict.note).toContain(`staging-api ${outcome}`);
      expect(verdict.note).toContain(OLD);
      expect(verdict.note).toContain(HEAD);
      expect(verdict.note).toContain('NOT claimed');
    });

    test(`staging-api "${outcome}": an equal API SHA is still not same-run evidence`, () => {
      const verdict = assertApiBuildMatchesPromotion(HEAD, HEAD, outcome, 'api');
      expect(verdict.sameBuild).toBe(false);
      expect(verdict.note).toContain('NOT claimed');
    });
  }

  for (const outcome of ['skipped', 'unconfigured']) {
    test(`staging-api "${outcome}": a non-200 /healthz records no API identity`, () => {
      const verdict = resolveApiIdentity(404, 'Not Found', HEAD, outcome, 'api');
      expect(verdict.apiSha).toBeNull();
      expect(verdict.sameBuild).toBe(false);
      expect(verdict.note).toContain('HTTP 404');
      expect(verdict.note).toContain('NOT claimed');
    });
  }

  for (const outcome of ['deployed', '']) {
    test(`staging-api "${outcome}": a non-200 /healthz fails`, () => {
      expect(() => resolveApiIdentity(404, 'Not Found', HEAD, outcome, 'api')).toThrow(
        /\[api\] API build identity request failed.*HTTP 404/,
      );
    });
  }

  test('a 200 /healthz flows through the strict verdict', () => {
    const body = `{"ok":true,"build_sha":"${HEAD}"}`;
    expect(resolveApiIdentity(200, body, HEAD, 'deployed', 'api')).toEqual({
      apiSha: HEAD,
      sameBuild: true,
      note: '',
    });
    expect(() =>
      resolveApiIdentity(200, `{"ok":true,"build_sha":"${OLD}"}`, HEAD, 'deployed', 'api'),
    ).toThrow(/API build identity mismatch/);
  });

  test('failed or cancelled staging-api never passes', () => {
    for (const outcome of ['failed', 'cancelled', 'surprise']) {
      expect(() => assertApiBuildMatchesPromotion(HEAD, HEAD, outcome, 'api')).toThrow(
        /staging-api outcome/,
      );
    }
  });
});

test('deployed build matches the promotion SHA (exact-head staging evidence)', async ({
  request,
}) => {
  const baseURL = stagingBaseUrl('skip', 'build-identity');
  if (!baseURL) {
    test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
    return;
  }
  await assertServingBuildMatchesPromotion(request, baseURL, 'build-identity');
});

test('only the opening and closing build reads emit candidate-identity', async ({}, testInfo) => {
  const head = 'a'.repeat(40);
  const env = { EXPECTED_BUILD_SHA: head, API_DEPLOY_OUTCOME: 'deployed' };
  const saved = Object.keys(env).map((key) => [key, process.env[key]] as const);
  Object.assign(process.env, env);
  const origin = 'https://staging.example.test';
  const initialAnnotationCount = testInfo.annotations.length;
  let apiSha = head;
  const request = {
    get: async (url: string) => ({
      status: () => 200,
      headers: () => ({}),
      text: async () =>
        JSON.stringify(url === `${origin}/api/build` ? { sha: head } : { ok: true, build_sha: apiSha }),
    }),
  } as unknown as APIRequestContext;
  const readIdentity = (phase: string) =>
    assertServingBuildMatchesPromotion(request, origin, phase, () => {});
  try {
    for (const phase of ['build-identity', 'listen-history-privacy', 'build-identity-final']) {
      await expect(readIdentity(phase)).resolves.toBe(head);
    }
    apiSha = 'b'.repeat(40);
    await expect(readIdentity('listen-history-privacy')).rejects.toThrow(/API build identity mismatch/);
    const phases = testInfo.annotations.slice(initialAnnotationCount)
      .filter(({ type }) => type === 'candidate-identity')
      .map(({ description }) => JSON.parse(description ?? '{}').phase);
    expect(phases).toEqual(['build-identity', 'build-identity-final']);
  } finally {
    testInfo.annotations.splice(initialAnnotationCount);
    for (const [key, value] of saved) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
});
