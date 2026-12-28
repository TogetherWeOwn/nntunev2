import { bare, calleeName, children, isFunction, path, read, type Node } from './late-writes.js';

/** Finds code that works until a member blocks site storage, or until a title has an emoji where it is cut. */

export type Trap = { line: number; does: string; code: string };
/**
 * Where a rejection goes. `caught`: a handler gets it. `kept`: the promise is awaited, stored, returned or passed on, so a `try` around it may get it.
 * A list passed to `Promise.resolve` is `kept` too, though nobody gets its rejections. `dropped`: nobody gets it.
 */
type Fate = 'caught' | 'kept' | 'dropped';
/** `promise`: the fate of a promise that this code gives. `items`: the fate of the promises in a list that it gives. `await` sees the first and gives the list back as it is. */
type Given = { promise: Fate; items: Fate };
/**
 * `caught`: an error thrown here is handled. `returns`: what happens to what this function returns. `late`: an error here rejects a promise of `fn`.
 * `scope`: the function this is in, and `fn` its name.
 */
type At = Given & { caught: boolean; returns: Given; late: boolean; scope: Node; fn?: string };

const STORAGE = /^((window|globalThis|self)\.)?(local|session)Storage$/;
/** Names that hold what a member or an artist wrote. */
const TEXT = /(^|[._])(title|subtitle|name|artist)$|(Title|Subtitle|Artist)$|(album|artist|display|playlist|song|track)Name$/;
const KEEPS_TEXT = new Set(['trim', 'trimStart', 'trimEnd', 'replace', 'replaceAll', 'normalize', 'toLowerCase', 'toUpperCase']);
const CUTS = new Set(['slice', 'substring', 'substr']);
/** An error in a callback of these rejects the promise that the call gives. */
const REJECTS = new Set(['then', 'catch', 'finally']);
/** These put what the callback returns in a list. */
const LISTS = new Set(['map', 'flatMap']);
/** These lose a promise that the callback returns. */
const LOSES = new Set(['every', 'filter', 'find', 'findIndex', 'forEach', 'some', 'sort']);
const FOLLOWED = new Set([...REJECTS, ...LISTS, ...LOSES, 'reduce']);
/** Whether `parent` runs `node` in a way this check follows. A callback of any other call counts as unhandled, even one that runs at once, as in `Array.from`. */
const runsHere = (node: Node, parent?: Node): parent is Node => parent?.type === 'CallExpression' && (parent.callee === node || FOLLOWED.has(calleeName(parent)));

/** Whether an error in a function that runs here is handled. A `late` one rejects a promise, which reaches a `try` only by an `await` in it. A promise that is kept gets the benefit of the doubt. */
const handles = (at: At, late: boolean) => (late ? at.promise === 'caught' || (at.promise === 'kept' && at.caught) : at.caught);

/** `.catch()`, `.catch(undefined)` and `.then(done, null)` handle nothing. Any other value is taken to be a function, such as `handlers[name]`. */
const isHandler = (node?: Node) => !!node && node.type !== 'Literal' && node.operator !== 'void' && path(node) !== 'undefined';

/** What happens to what `child` gives, when `at` happens to what `node` gives. */
function given(node: Node, child: Node, at: At): Given {
	const same = { promise: at.promise, items: at.items }, dropped: Given = { promise: 'dropped', items: 'dropped' };
	const other: Fate = at.promise === 'caught' ? 'caught' : 'kept', unknown = { promise: other, items: other };
	if (node.type === 'ExpressionStatement' || node.operator === 'void') return dropped;
	if (node.type === 'AwaitExpression') return { promise: 'kept', items: at.items };
	if (node.type === 'ReturnStatement') return at.returns;
	if (node.type === 'ArrayExpression') return { promise: at.items, items: at.items };
	if (node.type === 'LogicalExpression') return child === node.right ? same : unknown;
	if (node.type !== 'CallExpression') return [node.expression, node.object, node.consequent, node.alternate, isFunction(node) && node.body, node.type === 'SpreadElement' && node.argument].includes(child) ? same : unknown;

	const name = calleeName(node), all = /^Promise\.(all|any|race|allSettled)$/.exec(path(node.callee))?.[1];
	if (child === node.callee) {
		if (bare(child).type !== 'MemberExpression') return same;
		if (!REJECTS.has(name)) return unknown;
		const promise = isHandler(node.arguments[name === 'catch' ? 0 : name === 'then' ? 1 : -1]) ? 'caught' : at.promise;
		return { promise, items: name !== 'then' ? at.items : promise === 'caught' ? 'caught' : 'kept' };
	}
	if (all) return all === 'allSettled' ? { promise: 'caught', items: 'caught' } : { promise: at.promise, items: at.promise };
	if (LISTS.has(name)) return { promise: at.items, items: at.items };
	return LOSES.has(name) ? dropped : REJECTS.has(name) || name === 'reduce' ? same : unknown;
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

/** A position as a number and the other parts: `98 - words.length` is 98 and `-words.length`. */
function position(node: Node): { at: number; parts: { sign: number; node: Node }[] } {
	node = bare(node);
	if (typeof node.value === 'number') return { at: node.value, parts: [] };
	if (node.type !== 'BinaryExpression' || !/^[+-]$/.test(node.operator)) return { at: 0, parts: [{ sign: 1, node }] };
	const left = position(node.left), right = position(node.right), sign = node.operator === '-' ? -1 : 1;
	return { at: left.at + sign * right.at, parts: [...left.parts, ...right.parts.map((part) => ({ ...part, sign: sign * part.sign }))] };
}

/** `path`: the nodes from the scope down to the one that gives the value. */
type Value = { node: Node; test?: Node; declared?: boolean; adds?: boolean; retains?: boolean; path: Node[] };
const LOOP = /^(For(In|Of)?|(Do)?While)Statement$/, EXIT = /^(Break|Return|Throw)Statement$/;
const NONE: Node = { type: 'Literal', start: 0, end: 0, value: 0 }, ONE: Node = { ...NONE, value: 1 };

/** Each value that `scope` gives `name`, with the test it waits for. `cut++` adds one. `cut ||= 1` only sets it. */
function valuesOf(scope: Node, name: string): Value[] {
	const values: Value[] = [];
	const walk = (node: Node, above: Node[], test?: Node): void => {
		const path = [...above, node];
		if (node.type === 'VariableDeclarator' && node.id.name === name) values.push({ node: bare(node.init ?? NONE), declared: true, path });
		if (node.type === 'AssignmentExpression' && node.left.name === name) values.push({ node: bare(node.right), test, adds: node.operator !== '=', retains: node.operator === '|=' || node.operator === '||=', path });
		if (node.type === 'UpdateExpression' && node.argument.name === name) values.push({ node: ONE, test, adds: true, path });
		for (const child of children(node)) walk(child, path, node.test && child !== node.test ? node.test : test);
	};
	walk(scope, []);
	return values;
}

const count = (node: Node, is: (node: Node, parent?: Node) => boolean, parent?: Node): number => children(node).reduce((sum, child) => sum + count(child, is, node), Number(is(node, parent)));

/** False only for a function with one use: a call where it is written, or a call without arguments that is a statement next to its declaration. */
function runsAgain(path: Node[], at: number): boolean {
	const fn = path[at]!, parent = path[at - 1]!;
	const uses = (name: string, within: Node) => count(within, (node, owner) =>
		node.type === 'Identifier' && node.name === name && !(owner?.type === 'MemberExpression' && !owner.computed && owner.property === node));
	if (fn.async || fn.generator || (fn.id && uses(fn.id.name, fn) > 1)) return true;
	if (parent.callee === fn) return false;
	const declared = parent.type === 'VariableDeclarator', name = (declared ? parent : fn).id?.name, block = path[at - (declared ? 3 : 1)];
	const isCall = ({ type, expression }: Node) => type === 'ExpressionStatement' && expression.type === 'CallExpression' && expression.callee.name === name;
	return !name || fn.params.length > 0 || !/^(BlockStatement|Program)$/.test(block?.type ?? '') || !block!.body.some(isCall) || uses(name, path[0]!) !== (declared && fn.id?.name === name ? 3 : 2);
}

/** False only for the start of a loop, `do { … } while (false)`, and a loop with no `continue` that a block around the end of `path` always leaves. */
function loopsAgain(path: Node[], at: number): boolean {
	const loop = path[at]!, child = path[at + 1];
	if (child === loop.init || child === loop.right || (loop.type === 'DoWhileStatement' && loop.test.value === false)) return false;
	if (count(loop, (node) => node.type === 'ContinueStatement')) return true;
	for (let i = at + 1; /^(Block|If)Statement$/.test(path[i]!.type); i++) if (path[i]!.type === 'BlockStatement' && path[i]!.body.some((node: Node) => EXIT.test(node.type))) return false;
	return true;
}

/** The value of a class field runs for each new object, and that of a static one once. */
const setsField = (node: Node, child?: Node) => /^(PropertyDefinition|AccessorProperty)$/.test(node.type) && !node.static && child === node.value;

/** Whether each loop, function or class field that may repeat the end of `path`, by the checks above, also runs `start` each time. */
function oncePerStart(path: Node[], start: Node[]): boolean {
	const at = path.findLastIndex((node, i) => i > 0 && (isFunction(node) ? runsAgain(path, i) : LOOP.test(node.type) ? loopsAgain(path, i) : setsField(node, path[i + 1])));
	return at < 0 || path[at + 1] === start[at + 1];
}

/** Whether `node` moves a cut by one or nothing, and a read that `near` accepts decides which: `split ? 1 : 0`, `Number(split)`, or a name that gets only such values.
 * A name that `++` or `+=` changes must start at 0 and have no other change. That change must not repeat from one start, as far as `oncePerStart` can tell.
 * A name declared without a value is treated as 0.
 * None of this shows that a change runs at all, or runs before the cut. */
function corrects(node: Node, scope: Node, near: (node: Node) => boolean): boolean {
	const isStep = (node: Node, seen: string[] = []): boolean => {
		node = bare(node);
		if (node.type === 'ConditionalExpression') return isStep(node.consequent, seen) && isStep(node.alternate, seen);
		if (node.type === 'LogicalExpression') return isStep(node.left, seen) && isStep(node.right, seen);
		if (node.type === 'UnaryExpression') return node.operator === '!' || (/^[+-]$/.test(node.operator) && isStep(node.argument, seen));
		if (node.type === 'CallExpression') return path(node.callee) === 'Number' && !!node.arguments[0] && isStep(node.arguments[0], seen);
		if (node.type !== 'Identifier') return [0, 1, true, false].includes(node.value) || /^([!=]==?|[<>]=?)$/.test(node.operator);
		if (seen.includes(node.name)) return true;
		const values = valuesOf(scope, node.name), single = values.length === 2 && values[0]!.node.value === 0;
		return !!values[0]?.declared && values.every((value) => isStep(value.node, [...seen, node.name]) && (!value.adds || (single && (value.retains || oncePerStart(value.path, values[0]!.path)))));
	};
	const decides = (node: Node, seen: string[] = []): boolean => {
		if (near(node)) return true;
		if (node.type !== 'Identifier') return children(node).some((child) => decides(child, seen));
		// `let cut = 0` is the value before the read corrects it.
		const values = seen.includes(node.name) ? [] : valuesOf(scope, node.name).filter((value) => !value.declared || value.node.type !== 'Literal');
		return values.length > 0 && values.every(({ node: value, test }) => [value, test].some((part) => part && decides(part, [...seen, node.name])));
	};
	return isStep(node) && decides(node);
}

/** Whether `scope` uses a character next to `cut`. Both must name the same parts, except one that `corrects` the cut. */
function checksCut(scope: Node, cut: Node, text: string): boolean {
	const written = (node: Node) => text.slice(bare(node).start, bare(node).end);
	const show = (parts: { sign: number; node: Node }[]) => parts.map((part) => `${part.sign} ${written(part.node)}`).sort().join();
	const end = position(cut.arguments[1]);
	const reads = (parts: typeof end.parts) => (node: Node): boolean => {
		if (node.type !== 'CallExpression' || !/^(charCode|codePoint)At$/.test(calleeName(node)) || bare(node.callee).type !== 'MemberExpression' || !node.arguments[0]) return false;
		const read = position(node.arguments[0]);
		return written(bare(node.callee).object) === written(bare(cut.callee).object) && Math.abs(read.at - end.at) <= 1 && show(read.parts) === show(parts);
	};
	const near = reads(end.parts);
	const search = (node: Node): boolean => near(node) || (!(node.type === 'ExpressionStatement' && near(node.expression)) && children(node).some(search));
	return search(scope) || end.parts.some((part) => corrects(part.node, scope, reads(end.parts.filter((other) => other !== part))));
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
			const returns: Given = now ? { promise: at.promise, items: at.items } : { promise: 'kept', items: 'kept' };
			at = { ...returns, returns, caught: now && handles(at, late), late: late || (now && at.late), scope: node, fn: now ? at.fn : fn };
		}
		for (const child of children(node)) {
			// `deps.sessionStorage()`, `{ sessionStorage: … }` and a declaration only name it.
			if (!node.computed && (child === node.property || (child === node.key && !node.shorthand))) continue;
			if (child === node.id && !/^Export/.test(parent?.type ?? '')) continue;
			const caught = at.caught || (node.type === 'TryStatement' && child === node.block && !!node.handler);
			visit(child, { ...at, ...given(node, child, at), caught }, node);
		}
	};
	visit(ast, { promise: 'kept', items: 'kept', returns: { promise: 'kept', items: 'kept' }, caught: false, late: false, scope: ast });
	// A helper is fine when everything that calls it handles the error.
	return found.filter(({ fn, late }) => !fn || !uses.get(fn)?.every((handled) => handled(late))).map(({ line, does, code }) => ({ line, does, code }));
}
