import { bare, calleeName, children, isFunction, path, read, type Node } from './late-writes.js';

/** Finds code that works until a member blocks site storage, or until a title has an emoji where it is cut. */

export type Trap = { line: number; does: string; code: string };
/** `caught`: an error thrown here is handled. `placed`: this function looks at the characters it cuts between. `fn`: the function this is in. */
type At = { caught: boolean; placed: boolean; fn?: string };

const STORAGE = /^((window|globalThis|self)\.)?(local|session)Storage$/;
/** Names that hold what a member or an artist wrote. */
const TEXT = /(^|[._])(title|subtitle|name|artist)$|(Title|Subtitle|Artist)$|(album|artist|display|playlist|song|track)Name$/;
const KEEPS_TEXT = new Set(['trim', 'trimStart', 'trimEnd', 'replace', 'replaceAll', 'normalize', 'toLowerCase', 'toUpperCase']);
const CUTS = new Set(['slice', 'substring', 'substr']);
/** An error in a callback of these reaches the code that passed it. Any other callback runs later. */
const PASSES_ERRORS = new Set(['every', 'filter', 'find', 'findIndex', 'flatMap', 'forEach', 'map', 'reduce', 'some', 'sort', 'then', 'finally']);

/** `title`, `item.title`, `title.trim()`, `title ?? ''` or a template that holds one. */
function isText(node: Node): boolean {
	node = bare(node);
	if (node.type === 'LogicalExpression') return isText(node.left);
	if (node.type === 'TemplateLiteral') return node.expressions.some(isText);
	if (node.type !== 'CallExpression') return TEXT.test(path(node));
	return KEEPS_TEXT.has(calleeName(node)) && bare(node.callee).type === 'MemberExpression' && isText(bare(node.callee).object);
}

/** A length someone chose: `60`, `MAX_TITLE`, `98 - words.length`. A position that was found in the text is not one. */
function isLimit(node: Node): boolean {
	node = bare(node);
	if (node.type === 'BinaryExpression') return isLimit(node.left);
	if (node.type === 'CallExpression') return /^Math\.(min|max)$/.test(path(node.callee)) && node.arguments.some(isLimit);
	return typeof node.value === 'number' || /(^|\.)[A-Z][A-Z\d_]*$/.test(path(node));
}

const cutsText = (node: Node) =>
	node.type === 'CallExpression' && CUTS.has(calleeName(node)) && node.arguments[0]?.value === 0 && !!node.arguments[1] && isLimit(node.arguments[1]) && isText(bare(node.callee).object);

export function browserTraps(source: string, filename: string): Trap[] {
	if (!/Storage\b|\b(slice|substring|substr)\(0,/.test(source)) return [];
	const { text, ast } = read(source, filename);
	const found: (Trap & { fn?: string })[] = [];
	/** For each name, whether each use of it is a call whose error is handled. */
	const uses = new Map<string, boolean[]>();
	const add = (node: Node, does: string, fn?: string) => found.push({ line: text.slice(0, node.start).split('\n').length, does, code: text.slice(node.start, node.end), fn });

	const visit = (node: Node, at: At, parent?: Node): void => {
		if (STORAGE.test(path(node))) {
			if (!at.caught) add(node, 'reads site storage outside a try', at.fn);
			return;
		}
		if (node.type === 'Identifier') uses.set(node.name, [...(uses.get(node.name) ?? []), at.caught && parent?.type === 'CallExpression' && parent.callee === node]);
		if (cutsText(node) && !at.placed && !/^[!=]==?$/.test(parent?.operator ?? '')) add(node, 'cuts text with slice');
		if (isFunction(node)) {
			const now = parent?.type === 'CallExpression' && (parent.callee === node || PASSES_ERRORS.has(calleeName(parent)));
			const fn = node.id?.name ?? (parent?.type === 'VariableDeclarator' ? parent.id.name : undefined);
			at = { caught: now && at.caught, placed: /\.(charCode|codePoint)At\(/.test(text.slice(node.start, node.end)), fn: now ? at.fn : fn };
		}
		for (const child of children(node)) {
			// `deps.sessionStorage()`, `{ sessionStorage: … }` and a declaration only name it.
			if (!node.computed && (child === node.property || (child === node.key && !node.shorthand))) continue;
			if (child === node.id && !/^Export/.test(parent?.type ?? '')) continue;
			const handled = (node.type === 'TryStatement' && child === node.block && !!node.handler) || (node.type === 'CallExpression' && child === node.callee && calleeName(node) === 'catch');
			visit(child, handled ? { ...at, caught: true } : at, node);
		}
	};
	visit(ast, { caught: false, placed: false });
	// A helper is fine when everything that calls it handles the error.
	return found.filter(({ fn }) => !fn || !uses.get(fn)?.every(Boolean)).map(({ line, does, code }) => ({ line, does, code }));
}
