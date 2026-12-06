import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const tools = resolve(process.argv[2]);
const checker = fileURLToPath(new URL('./check.mjs', import.meta.url));

test('pre-push lint parses TypeScript and Svelte and reports rule violations', (t) => {
  const cwd = mkdtempSync(join(tmpdir(), 'nntune-lint-'));
  t.after(() => rmSync(cwd, { recursive: true }));
  const git = (...args) =>
    execFileSync('git', ['-c', 'commit.gpgSign=false', ...args], { cwd, encoding: 'utf8' }).trim();
  git('init', '--quiet');
  git('config', 'user.name', 'Lint Test');
  git('config', 'user.email', 'lint@example.com');
  const base = git('commit-tree', git('write-tree'), '-m', 'empty');
  const files = ['example.ts', 'Example.svelte'];
  const lint = () => {
    git('add', '--', ...files);
    const head = git('commit-tree', git('write-tree'), '-p', base, '-m', 'fixture');
    return spawnSync(process.execPath, [checker, tools, base, head, ...files], {
      cwd,
      encoding: 'utf8',
      timeout: 10000,
    });
  };

  writeFileSync(join(cwd, 'example.ts'), 'export const value = { count: 1 } satisfies { count: number };\n');
  writeFileSync(
    join(cwd, 'Example.svelte'),
    '<script lang="ts">\n  let { label }: { label: string } = $props();\n</script>\n\n<p>{label}</p>\n',
  );
  const clean = lint();
  assert.ifError(clean.error);
  assert.equal(clean.status, 0, clean.stderr);

  writeFileSync(
    join(cwd, 'example.ts'),
    'export function read() {\n  return { count: 1, count: 2 };\n  throw new Error();\n}\n',
  );
  writeFileSync(join(cwd, 'Example.svelte'), '<script lang="ts">\n  debugger;\n</script>\n');
  const invalid = lint();
  assert.ifError(invalid.error);
  assert.equal(invalid.status, 1, invalid.stderr);
  assert.doesNotMatch(invalid.stderr, /Parsing error|needs formatting/);
  assert.match(invalid.stderr, /Example\.svelte\n[^\n]*no-debugger/);
  assert.match(invalid.stderr, /example\.ts\n[^\n]*no-dupe-keys\n[^\n]*no-unreachable/);
});
