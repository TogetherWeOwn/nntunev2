import { test } from '@playwright/test';
import { stagingBaseUrl } from '../helpers/access.js';
import { assertServingBuildMatchesPromotion } from '../helpers/build-identity-live.js';

test('deployed build still matches the promotion SHA at journey end (superseded-deploy guard)', async ({
  request,
}) => {
  const baseURL = stagingBaseUrl('skip', 'build-identity-final');
  if (!baseURL) {
    test.skip(true, 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.');
    return;
  }
  try {
    await assertServingBuildMatchesPromotion(request, baseURL, 'build-identity-final');
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (/build identity (mismatch|is unknown|is malformed)/.test(message)) {
      throw new Error(
        '[build-identity-final] staging served a different build at the end of the ' +
          'journey than the promotion SHA — superseded by a newer deploy during the run; ' +
          'same-build evidence is void. ' +
          message,
      );
    }
    throw error;
  }
});
