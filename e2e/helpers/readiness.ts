import type { WallProbe } from './access.js';

export function assertPromotionReady(probe: WallProbe, context: string): void {
  const fail = (reason: string): Error =>
    new Error(
      `[${context}] promotion-readiness failed ` +
        `(HTTP ${probe.status}): ${reason} ` +
        'Promotion requires HTTP 200 JSON {ok:true}. See e2e/README.md.',
    );

  if (probe.status !== 200) {
    throw fail('readiness did not return HTTP 200.');
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(probe.bodyText);
  } catch {
    const contentType =
      probe.headers['content-type'] ?? probe.headers['Content-Type'] ?? 'unknown';
    throw fail(`body is not valid JSON (content-type: ${contentType}).`);
  }

  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
    throw fail('JSON body is not an object.');
  }
  if ((parsed as Record<string, unknown>).ok !== true) {
    throw fail('JSON body does not carry ok:true (strictly boolean).');
  }
}
