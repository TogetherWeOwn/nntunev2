import { existsSync } from 'node:fs';

export const REAL_NZB_PATH_ENV = 'TEST_NZB_PATH';

export const RAR_PLAYBACK_FOLLOW_UP = 'TWO-1174';

export const REAL_NZB_RAR_SKIP =
  'real-NZB fixture mode (secret-held RAR set): no completable ingest exists ' +
  'until RAR read lands (the pipeline fails an RAR-only subset permanent at ' +
  'transcode), so ingest, reload and decoded-audio legs skip by name ' +
  '(see e2e/README.md); parked legs un-park under TWO-1174.';

export function resolveRealNzbFixture(
  envPath: string | undefined,
  exists: (candidate: string) => boolean,
): string | null {
  if (typeof envPath !== 'string') return null;
  const trimmed = envPath.trim();
  if (trimmed === '') return null;
  return exists(trimmed) ? trimmed : null;
}

export function realNzbActive(): boolean {
  return resolveRealNzbFixture(process.env[REAL_NZB_PATH_ENV], existsSync) !== null;
}

export function requireRealNzbFixture(): string {
  const staged = resolveRealNzbFixture(process.env[REAL_NZB_PATH_ENV], existsSync);
  if (staged === null) {
    throw new Error(
      `[real-nzb] no staged real-NZB fixture (${REAL_NZB_PATH_ENV} unset, blank or missing): ` +
        'the journey ingests only the secret-held real NZB staged at that path by ' +
        'whoever runs it — there is no synthetic fallback.',
    );
  }
  return staged;
}
