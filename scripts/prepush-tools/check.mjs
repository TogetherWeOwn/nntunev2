import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { join } from 'node:path';

const [tools, base, head, ...files] = process.argv.slice(2);
const require = createRequire(join(tools, 'package.json'));
const { ESLint } = require('eslint');
const ts = require('@babel/eslint-parser');
const svelte = require('svelte-eslint-parser');
const prettier = require('prettier');
const tsOptions = {
  requireConfigFile: false,
  babelOptions: { babelrc: false, configFile: false, parserOpts: { plugins: ['typescript'] } },
};
const eslint = new ESLint({
  overrideConfigFile: true,
  overrideConfig: [
    {
      files: ['**/*.{js,mjs,ts,svelte}'],
      rules: { 'no-debugger': 'error', 'no-dupe-keys': 'error', 'no-unreachable': 'error' },
    },
    { files: ['**/*.ts'], languageOptions: { parser: ts, parserOptions: tsOptions } },
    {
      files: ['**/*.svelte'],
      languageOptions: {
        parser: svelte,
        parserOptions: { ...tsOptions, parser: require.resolve('@babel/eslint-parser') },
      },
    },
  ],
});

const added = new Set(
  execFileSync('git', ['diff', '--name-only', '--no-renames', '--diff-filter=A',
    '-z', base, head, '--', ...files], { encoding: 'utf8' }).split('\0'),
);
const results = [];
for (const file of files) {
  const contents = execFileSync('git', ['show', `${head}:${file}`], { encoding: 'utf8' });
  if (!file.endsWith('.css')) results.push(...await eslint.lintText(contents, { filePath: file }));
  const web = file.startsWith('apps/web/');
  const options = {
    filepath: file, useTabs: web, tabWidth: 2, singleQuote: true, printWidth: 100,
    trailingComma: web ? 'none' : 'all', plugins: [require.resolve('prettier-plugin-svelte')],
  };
  if (await prettier.check(contents, options)) continue;
  // Enforce formatting for new files and files already formatted at the base.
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
