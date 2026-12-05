import { execFileSync } from 'node:child_process';
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';

const [tools, base, ...files] = process.argv.slice(2);
const require = createRequire(join(tools, 'package.json'));
const { ESLint } = require('eslint');
const ts = require('@typescript-eslint/parser');
const svelte = require('svelte-eslint-parser');
const prettier = require('prettier');
const eslint = new ESLint({
  overrideConfigFile: true,
  overrideConfig: [
    {
      files: ['**/*.{js,mjs,ts,svelte}'],
      rules: { 'no-debugger': 'error', 'no-dupe-keys': 'error', 'no-unreachable': 'error' },
    },
    { files: ['**/*.ts'], languageOptions: { parser: ts } },
    {
      files: ['**/*.svelte'],
      languageOptions: { parser: svelte, parserOptions: { parser: ts } },
    },
  ],
});

const added = new Set(
  execFileSync('git', ['diff', '--name-only', '--no-renames', '--diff-filter=A',
    '-z', base, 'HEAD', '--', ...files], { encoding: 'utf8' }).split('\0'),
);
const results = [];
for (const file of files) {
  const contents = await readFile(file, 'utf8');
  if (!file.endsWith('.css')) results.push(...await eslint.lintText(contents, { filePath: file }));
  const options = {
    filepath: file, useTabs: true, singleQuote: true, printWidth: 100,
    trailingComma: 'none', plugins: [require.resolve('prettier-plugin-svelte')],
  };
  if (await prettier.check(contents, options)) continue;
  // Existing files may predate Prettier. Preserve their current style while
  // requiring new files and previously formatted files to pass the check.
  if (added.has(file) || await prettier.check(
    execFileSync('git', ['show', `${base}:${file}`], { encoding: 'utf8' }), options,
  )) {
    console.error(`Prettier: ${file} needs formatting`);
    process.exitCode = 1;
  }
}
const formatter = await eslint.loadFormatter('stylish');
console.error(formatter.format(results));
if (results.some(({ errorCount }) => errorCount > 0)) process.exitCode = 1;
