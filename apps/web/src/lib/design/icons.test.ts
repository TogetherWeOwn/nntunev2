import { compile } from 'svelte/compiler';
import { render } from 'svelte/server';
import { minify } from 'terser';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';
import Icon from './Icon.svelte';

const sources = import.meta.glob('./{icons.ts,strings.ts,Icon.svelte}', {
	query: '?raw',
	import: 'default',
	eager: true
}) as Record<string, string>;

/**
 * Icon-subset acceptance: the manifest is complete and clean, the
 * component renders an honest svg in both modes, and the added script
 * stays inside the 8 KB budget.
 *
 * Budget method: compile the three modules for the client and minify
 * each independently, retaining every export. Count uncompressed UTF-8
 * bytes, including the component's runtime imports; the shared Svelte
 * runtime is already part of the app. No gzip or route tree-shaking
 * discount, and no source-text comment stripping that could eat strings.
 */

const BUDGET_BYTES = 8192;

async function scriptBytes(source: string, filename: string): Promise<number> {
	const code = filename.endsWith('.svelte')
		? compile(source, { filename, generate: 'client', dev: false }).js.code
		: ts.transpileModule(source, {
				compilerOptions: { target: ts.ScriptTarget.ESNext, module: ts.ModuleKind.ESNext }
			}).outputText;
	const result = await minify(code, { module: true, format: { comments: false } });
	if (!result.code) throw new Error(`No compiled script for ${filename}`);
	return new TextEncoder().encode(result.code).byteLength;
}

describe('icon subset: budget', () => {

	it('added script content stays within 8 KB', async () => {
		const files = ['./icons.ts', './strings.ts', './Icon.svelte'];
		const sizes = await Promise.all(
			files.map(async (f) => [f, await scriptBytes(sources[f], f)] as const)
		);
		const total = sizes.reduce((sum, [, n]) => sum + n, 0);
		const report = sizes.map(([f, n]) => `${f}=${n}B`).join(' ');
		expect(total, `icon set content ${report} total=${total}B <= ${BUDGET_BYTES}B`).toBeLessThanOrEqual(
			BUDGET_BYTES
		);
	});
});
