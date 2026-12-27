import ts from 'typescript';
import { expect, test } from 'vitest';
import { children, read, type Node } from './late-writes.js';
import known from './presence-known.json';

const sources = import.meta.glob<string>(['/src/**/*.{svelte,ts,js}', '!/src/**/*.test.*', '!/src/**/*.d.ts', '!/src/lint/**'], { query: '?raw', import: 'default', eager: true });

// Check template expressions alongside the component's imports and typed props.
function component(source: string, file: string) {
	const { ast } = read(source, file);
	const parts: string[] = [];
	const add = (node: Node) => source.slice(node.start, node.end);
	for (const script of [ast.module, ast.instance]) if (script) parts.push(add(script.content));
	function visit(node: Node) {
		for (const child of children(node)) {
			if (child === node.test) parts.push(`if (${add(child)}) {}`);
			else if (child === node.expression || child.type.endsWith('Expression')) parts.push(`(${add(child)})`);
			else visit(child);
		}
	}
	visit(ast.fragment);
	return parts.join(';\n');
}

function scalar(type: ts.Type): boolean {
	return type.isUnionOrIntersection() ? type.types.some(scalar) :
		!!(type.flags & (ts.TypeFlags.StringLike | ts.TypeFlags.NumberLike | ts.TypeFlags.Any | ts.TypeFlags.Unknown));
}

function booleanFilter(call: ts.CallExpression) {
	const method = call.expression;
	let predicate = call.arguments[0];
	while (predicate && ts.isParenthesizedExpression(predicate)) predicate = predicate.expression;
	if (!predicate || !ts.isIdentifier(predicate) || predicate.text !== 'Boolean') return;
	if (ts.isPropertyAccessExpression(method) && method.name.text === 'filter') return method.expression;
	if (ts.isElementAccessExpression(method) && ts.isStringLiteralLike(method.argumentExpression) &&
		method.argumentExpression.text === 'filter') return method.expression;
}

const catalogueModule = /\/(catalogue|artist|album|track|share-pages)\//;

const models = ['src/lib/catalogue/client.ts', 'src/lib/share-pages/read-share.ts'];

function catalogueFields(program: ts.Program) {
	const checker = program.getTypeChecker();
	const fields = new Set([
		'alt', 'artistName', 'artistMbid', 'creator', 'recordingMbid', 'subtitle',
		'duration', 'durationMs', 'elapsed', 'seconds', 'volume'
	]);
	for (const file of models) {
		for (const node of program.getSourceFile(file)?.statements ?? []) {
			if (!ts.isTypeAliasDeclaration(node) || !/^(Catalogue.*|AlbumVersion|Share)$/.test(node.name.text)) continue;
			for (const field of checker.getTypeAtLocation(node).getProperties()) fields.add(field.name);
		}
	}
	return fields;
}

function violations(files: Record<string, string>) {
	const options: ts.CompilerOptions = {
		module: ts.ModuleKind.ESNext, moduleResolution: ts.ModuleResolutionKind.Bundler,
		target: ts.ScriptTarget.ESNext, strict: true, types: [], allowJs: true
	};
	const host = ts.createCompilerHost(options);
	const inputs = new Map<string, string>();
	for (const [file, source] of Object.entries(files)) {
		if (!/Storage\b|\|\||\bfilter\b/.test(source)) continue;
		const name = file.slice(1);
		if (file.endsWith('.svelte')) inputs.set(name + '.lint.ts', component(source, file));
		else inputs.set(name, source);
	}
	host.readFile = (name) => inputs.get(name) ?? ts.sys.readFile(name);
	const program = ts.createProgram([...inputs.keys(), ...models], options, host);
	const checker = program.getTypeChecker();
	const fields = catalogueFields(program);
	const found: string[] = [];
	for (const name of inputs.keys()) {
		const file = program.getSourceFile(name)!;
		const catalogue = catalogueModule.test(name) || file.statements.some((s) =>
			ts.isImportDeclaration(s) && catalogueModule.test(s.moduleSpecifier.getText(file)));

		function fromCatalogue(node: ts.Node, seen = new Set<ts.Node>()): boolean {
			if (catalogue) return true;
			if (seen.has(node)) return false;
			seen.add(node);
			if (ts.isIdentifier(node)) {
				if (fields.has(node.text)) return true;
				const declaration = checker.getSymbolAtLocation(node)?.valueDeclaration;
				if (declaration && (ts.isVariableDeclaration(declaration) || ts.isBindingElement(declaration))) {
					return fromCatalogue(declaration, seen);
				}
			}
			if (ts.isElementAccessExpression(node) && ts.isStringLiteralLike(node.argumentExpression)) return fields.has(node.argumentExpression.text);
			return ts.forEachChild(node, (child) => fromCatalogue(child, seen)) ?? false;
		}

		function report(node: ts.Node) {
			if (ts.isCallExpression(node.parent) && node === node.parent.expression) node = node.parent;
			found.push(name.replace(/\.lint\.ts$/, '') + ' ' + node.getText(file).replace(/\s+/g, ' '));
		}
		function visit(node: ts.Node) {
			if (ts.isTypeNode(node) || ts.isPropertySignature(node)) return;
			if (name !== 'src/lib/settings/storage.ts' && (ts.isIdentifier(node) || ts.isStringLiteralLike(node)) && /^(local|session)Storage$/.test(node.text)) {
				const parent = node.parent;
				if (ts.isElementAccessExpression(parent) || ts.isBindingElement(parent)) report(parent);
				else if (ts.isPropertyAssignment(parent) && node === parent.name) return;
				else if (ts.isPropertyAccessExpression(parent) && node === parent.name) {
					if (!checker.getTypeAtLocation(parent).getCallSignatures().length) report(parent.parent);
				} else if (ts.isIdentifier(node)) report(parent);
			}
			if (ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.BarBarToken
				&& scalar(checker.getTypeAtLocation(node.left)) && fromCatalogue(node.left)) report(node);
			const list = ts.isCallExpression(node) && booleanFilter(node);
			if (list && fromCatalogue(list)) {
				const item = checker.getTypeAtLocation(list).getNumberIndexType();
				if (!item || scalar(item)) report(node);
			}
			ts.forEachChild(node, visit);
		}
		visit(file);
	}
	return found.sort();
}

test('no new direct storage access or truthiness checks on catalogue values', { timeout: 30_000 }, () => {
	const found = violations(sources);
	expect(found, `Use setting() in src/lib/settings/storage.ts for storage, even inside try.
Use ?? for defaults and .filter(isPresent) from src/lib/format.ts for catalogue fields. Remove fixed entries from presence-known.json.`).toEqual(known);
});

test('checks guarded storage, typed aliases and markup without flagging boolean logic', () => {
	const found = violations({
		'/card.svelte': `<script lang="ts">
			let { year, title, enabled }: { year: number | null; title: string; enabled: boolean } = $props();
			try { window.localStorage.getItem('key'); } catch {}
			const yearLabel = year || 2000;
			const active = enabled || title === 'live';
			const display = title ?? 'untitled';
		</script>
		{title || 'untitled'} {[year, title].filter(Boolean)}`,
		'/prefs.ts': `const { sessionStorage: session } = window;
			globalThis['localStorage'].clear();
			const values = [false, true].filter(Boolean);
			const status = input.trim() || 'pending';
			const dates = [record.year];
			dates.filter(Boolean);`
	});
	expect(found).toEqual([
		'card.svelte [year, title].filter(Boolean)',
		"card.svelte title || 'untitled'",
		"card.svelte window.localStorage.getItem('key')",
		'card.svelte year || 2000',
		'prefs.ts dates.filter(Boolean)',
		"prefs.ts globalThis['localStorage']",
		'prefs.ts sessionStorage: session'
	]);
});
