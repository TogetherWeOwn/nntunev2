import { bare, calleeName, children, isFunction, path, read, type Node } from './late-writes.js';

/** Finds code that works until a member blocks site storage, or until a title has an emoji where it is cut. */

export type Trap = { line: number; does: string; code: string };
/**
 * `caught`: an error thrown here is handled. `promise`: what happens to a promise made here. `late`: an error here rejects a promise of `fn`.
 * `scope`: the function this is in, and `fn` its name.
 */
type At = { caught: boolean; promise: 'caught' | 'kept' | 'dropped'; late: boolean; scope: Node; fn?: string };

const STORAGE = /^((window|globalThis|self)\.)?(local|session)Storage$/;
/** Names that hold what a member or an artist wrote. */
const TEXT = /(^|[._])(title|subtitle|name|artist)$|(Title|Subtitle|Artist)$|(album|artist|display|playlist|song|track)Name$/;
const KEEPS_TEXT = new Set(['trim', 'trimStart', 'trimEnd', 'replace', 'replaceAll', 'normalize', 'toLowerCase', 'toUpperCase']);
const CUTS = new Set(['slice', 'substring', 'substr']);
/** An error in a callback of these rejects the promise that the call gives. */
const REJECTS = new Set(['then', 'catch', 'finally']);
/** An error in a callback of these reaches the code that passed it. Any other callback runs later. */
const PASSES_ERRORS = new Set(['every', 'filter', 'find', 'findIndex', 'flatMap', 'forEach', 'map', 'reduce', 'some', 'sort', ...REJECTS]);
const runsHere = (node: Node, parent?: Node): parent is Node => parent?.type === 'CallExpression' && (parent.callee === node || PASSES_ERRORS.has(calleeName(parent)));
/** A `try` sees a rejection only when the code keeps the promise, to await it or hand it on. */
const handles = (at: At, late: boolean) => (late ? at.promise === 'caught' || (at.promise === 'kept' && at.caught) : at.caught);

/** Whether `child` is a promise's `x` in `x.catch(…)` or `x.then(…, onError)`. */
const isCaught = (node: Node, child: Node) =>
	node.type === 'CallExpression' && child === node.callee && (calleeName(node) === 'catch' || (calleeName(node) === 'then' && node.arguments.length > 1));

/** Whether dropping what `node` gives also drops what `child` gives. */
function dropsWith(node: Node, child: Node): boolean {
	if (node.type === 'CallExpression') return child === node.callee || PASSES_ERRORS.has(calleeName(node)) || /^Promise\.(all|any|race)$/.test(path(node.callee));
	if (node.type === 'LogicalExpression') return child === node.right;
	return node.type === 'ArrayExpression' || [node.expression, node.object, node.consequent, node.alternate, node.body].includes(child);
}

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

/** Whether `scope` uses a character next to `cut`. A length is compared by its first part: `98` in `98 - words.length`. */
function checksCut(scope: Node, cut: Node, text: string): boolean {
	const written = (node: Node) => text.slice(bare(node).start, bare(node).end);
	const first = (node: Node): unknown => (bare(node).type === 'BinaryExpression' ? first(bare(node).left) : (bare(node).value ?? written(node)));
	const limit = first(cut.arguments[1]), near = [limit, Number(limit) - 1, Number(limit) + 1], cutText = written(bare(cut.callee).object);
	const checks = (node: Node): boolean =>
		node.type === 'CallExpression' && bare(node.callee).type === 'MemberExpression' && /^(charCode|codePoint)At$/.test(calleeName(node)) &&
		written(bare(node.callee).object) === cutText && !!node.arguments[0] && near.includes(first(node.arguments[0]));
	const search = (node: Node): boolean => checks(node) || (!(node.type === 'ExpressionStatement' && checks(node.expression)) && children(node).some(search));
	return search(scope);
}

const cutsText = (node: Node) =>
	node.type === 'CallExpression' && CUTS.has(calleeName(node)) && bare(node.callee).type === 'MemberExpression' && node.arguments[0]?.value === 0 && !!node.arguments[1] && isLimit(node.arguments[1]) && isText(bare(node.callee).object);

export function browserTraps(source: string, filename: string): Trap[] {
	if (!/Storage\b|\b(slice|substring|substr)\(\s*0\s*,/.test(source)) return [];
	const { text, ast } = read(source, filename);
	const found: (Trap & { fn?: string; late: boolean })[] = [];
	/** For each name, whether each use of it is a call whose error is handled, `late` or not. */
	const uses = new Map<string, ((late: boolean) => boolean)[]>();
	const use = (name: string, handled: (late: boolean) => boolean) => uses.set(name, [...(uses.get(name) ?? []), handled]);
	const add = (node: Node, does: string, { fn, late = false }: Partial<At> = {}) => found.push({ line: text.slice(0, node.start).split('\n').length, does, code: text.slice(node.start, node.end), fn, late });

	const visit = (node: Node, at: At, parent?: Node): void => {
		if (STORAGE.test(path(node))) {
			if (!at.caught) add(node, 'reads site storage outside a try', at);
			return;
		}
		if (node.type === 'Identifier') use(node.name, (late) => runsHere(node, parent) && handles(at, late || REJECTS.has(calleeName(parent))));
		if (node.type === 'ExportNamedDeclaration') for (const { id } of node.declaration?.declarations ?? []) use(id.name, () => false);
		if (cutsText(node) && !checksCut(at.scope, node, text) && !/^[!=]==?$/.test(parent?.operator ?? '')) add(node, 'cuts text with slice');
		if (isFunction(node)) {
			const now = runsHere(node, parent);
			const late = node.async || (now && REJECTS.has(calleeName(parent)));
			const fn = node.id?.name ?? (parent?.type === 'VariableDeclarator' ? parent.id.name : undefined);
			at = { caught: now && handles(at, late), promise: now ? at.promise : 'kept', late: late || (now && at.late), scope: node, fn: now ? at.fn : fn };
		}
		for (const child of children(node)) {
			// `deps.sessionStorage()`, `{ sessionStorage: … }` and a declaration only name it.
			if (!node.computed && (child === node.property || (child === node.key && !node.shorthand))) continue;
			if (child === node.id && !/^Export/.test(parent?.type ?? '')) continue;
			const caught = at.caught || (node.type === 'TryStatement' && child === node.block && !!node.handler);
			const promise = node.type === 'ExpressionStatement' || node.operator === 'void' ? 'dropped' : isCaught(node, child) ? 'caught' : at.promise === 'dropped' && !dropsWith(node, child) ? 'kept' : at.promise;
			visit(child, { ...at, caught, promise }, node);
		}
	};
	visit(ast, { caught: false, promise: 'kept', late: false, scope: ast });
	// A helper is fine when everything that calls it handles the error.
	return found.filter(({ fn, late }) => !fn || !uses.get(fn)?.every((handled) => handled(late))).map(({ line, does, code }) => ({ line, does, code }));
}
