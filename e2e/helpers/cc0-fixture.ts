import { spawnSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

export const FIXTURE_SKIP_EXIT = 77;

export const FIXTURE_CONFIG_ENV = [
  'NNTUNE_FIXTURE_BASE_URL',
  'NNTUNE_FIXTURE_R2_ACCESS_KEY_ID',
  'NNTUNE_FIXTURE_R2_SECRET_ACCESS_KEY',
  'NNTUNE_FIXTURE_R2_ENDPOINT',
  'NNTUNE_FIXTURE_R2_ACCOUNT_ID',
  'NNTUNE_FIXTURE_R2_BUCKET',
  'NNTUNE_FIXTURE_CACHE_DIR',
] as const;

export type Cc0Fixture =
  | { status: 'ready'; path: string }
  | { status: 'skipped'; reason: string };

function repoRoot(): string {
  return join(dirname(fileURLToPath(import.meta.url)), '..', '..');
}

function runFetcher(args: string[], env: NodeJS.ProcessEnv): Cc0Fixture {
  const result = spawnSync(
    'python3',
    [join(repoRoot(), 'fixtures/cc0/fetch_fixture.py'), ...args],
    { encoding: 'utf-8', env },
  );
  if (result.error) {
    const code = (result.error as NodeJS.ErrnoException).code;
    if (code === 'ENOENT') {
      return {
        status: 'skipped',
        reason: 'CC0 fixture fetch skipped: python3 not found on PATH',
      };
    }
    throw result.error;
  }
  const stdout = (result.stdout ?? '').trim();
  const stderr = (result.stderr ?? '').trim();
  if (result.status === 0) {
    if (!stdout) throw new Error('fixture fetcher exited 0 without printing a path');
    return { status: 'ready', path: stdout };
  }
  if (result.status === FIXTURE_SKIP_EXIT) {
    return { status: 'skipped', reason: stderr };
  }
  throw new Error(stderr || `fixture fetcher failed (exit ${result.status})`);
}

export function cc0Track(
  position: number,
  env: NodeJS.ProcessEnv = process.env,
): Cc0Fixture {
  return runFetcher(['--position', String(position)], env);
}

export function cc0File(
  manifest: string,
  file: string,
  env: NodeJS.ProcessEnv = process.env,
): Cc0Fixture {
  return runFetcher(['--manifest', manifest, file], env);
}
