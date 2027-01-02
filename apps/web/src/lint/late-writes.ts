import { parse } from 'svelte/compiler';

/**
 * Finds code that sets `$state`, plays, queues or navigates after a wait without first asking whether the work is still wanted.
 * By then the member may have picked another song, clicked again, left the page or signed out.
 */

export type Node = { type: string; start: number; end: number } & Record<string, any>;
type Fn = Node & { params: Node[]; body: Node };
type Binding = { state: boolean; mutable: boolean; init?: Node; scope: Scope };
type Scope = { vars: Map<string, Binding>; parent?: Scope };
/** `checked`: the work was found to be current since it last waited. `failed`: this runs because something failed. `alone`: no second run can start. */
type Point = { checked: boolean; waited: boolean; failed: boolean; alone: boolean; ended: boolean };
type Write = { binding: Binding; name: string; at: Node; point: Point };
export type LateWrite = { line: number; does: string };

const FUNCTIONS = new Set(['FunctionDeclaration', 'FunctionExpression', 'ArrowFunctionExpression']);
const LOOPS = new Set(['ForStatement', 'WhileStatement', 'DoWhileStatement', 'ForOfStatement', 'ForInStatement']);
const WRAPPERS = new Set(['TSNonNullExpression', 'TSAsExpression', 'TSSatisfiesExpression', 'ParenthesizedExpression', 'ChainExpression']);
const MUTATORS = new Set(['push', 'pop', 'shift', 'unshift', 'splice', 'sort', 'reverse', 'fill', 'set', 'add', 'delete', 'clear']);
const PLAYS = new Set(['playAll', 'playSong', 'playCollection', 'playTracks', 'playQueue', 'playRowCollection', 'playRows', 'playSelected', 'playCurrent']);
const QUEUES = new Set(['enqueueTracks', 'enqueueNext', 'addRowsToQueue']);
const NOT_CODE = new Set(['loc', 'typeAnnotation', 'returnType', 'typeParameters', 'typeArguments']);

const isNode = (value: unknown): value is Node => typeof value === 'object' && value !== null && typeof (value as Node).type === 'string';
export const isFunction = (node: Node | undefined): node is Fn => !!node && FUNCTIONS.has(node.type);
export const children = (node: Node): Node[] => Object.entries(node).flatMap(([key, value]) => (NOT_CODE.has(key) ? [] : Array.isArray(value) ? value.filter(isNode) : isNode(value) ? [value] : []));

export function bare(node: Node): Node {
	while (WRAPPERS.has(node.type)) node = node.expression;
	return node;
}

function names(pattern: Node | null): string[] {
	switch (pattern?.type) {
		case 'Identifier': return [pattern.name];
		case 'AssignmentPattern': return names(pattern.left);
		case 'RestElement': return names(pattern.argument);
		case 'Property': return names(pattern.value);
		case 'ArrayPattern': return pattern.elements.flatMap(names);
		case 'ObjectPattern': return pattern.properties.flatMap(names);
		default: return [];
	}
}

/** `a.b.c` as written, or '' for anything else. */
export function path(node: Node): string {
	node = bare(node);
	if (node.type === 'Identifier') return node.name;
	if (node.type !== 'MemberExpression' || node.computed) return '';
	const object = path(node.object);
	return object && `${object}.${node.property.name}`;
}

export function calleeName(call: Node): string {
	const callee = bare(call.callee);
	return callee.type === 'MemberExpression' && !callee.computed ? callee.property.name : path(callee);
}

const isRune = (init: Node | null) =>
	init?.type === 'NewExpression' ? /^Svelte(Map|Set|Date|URL)/.test(path(init.callee)) : init?.type === 'CallExpression' && /^\$state(\.raw)?$/.test(path(init.callee));

const scopes = new WeakMap<Node, Scope>();

function scopeOf(body: Node, params: Node[], parent?: Scope): Scope {
	const known = scopes.get(body);
	if (known) return known;
	const scope: Scope = { vars: new Map(), parent };
	scopes.set(body, scope);
	const add = (name: string, state: boolean, mutable: boolean, init?: Node) => scope.vars.set(name, { state, mutable, init, scope });
	for (const name of params.flatMap(names)) add(name, false, false);
	const declare = (node: Node) => {
		if (node.type === 'VariableDeclaration') for (const { id, init } of node.declarations) for (const name of names(id)) add(name, isRune(init), node.kind !== 'const', init ?? undefined);
		if (node.type === 'FunctionDeclaration' && node.id) add(node.id.name, false, false, node);
		if (node.type === 'ImportDeclaration' && node.specifiers) for (const { local } of node.specifiers) add(local.name, /\.svelte(\.js)?$/.test(node.source.value), false);
		if (!isFunction(node)) children(node).forEach(declare);
	};
	declare(body);
	return scope;
}

const lookup = (scope: Scope | undefined, name: string): Binding | undefined => scope && (scope.vars.get(name) ?? lookup(scope.parent, name));

/** The `$state` that assigning to `node` changes. */
function stateOf(node: Node, scope: Scope): [string, Binding] | undefined {
	node = bare(node);
	while (node.type === 'MemberExpression') node = bare(node.object);
	const binding = node.type === 'Identifier' ? lookup(scope, node.name) : undefined;
	return binding?.state ? [node.name, binding] : undefined;
}

/** Every `$state` that one expression changes by itself. */
function changed(node: Node, scope: Scope): [string, Binding][] {
	const targets = node.type === 'UpdateExpression' ? [node.argument]
		: node.type === 'AssignmentExpression' ? (/Pattern$/.test(node.left.type) ? node.left.elements ?? node.left.properties.map((item: Node) => item.value ?? item.argument) : [node.left])
			: node.type === 'CallExpression' && bare(node.callee).type === 'MemberExpression' && MUTATORS.has(calleeName(node)) ? [bare(node.callee).object] : [];
	const sets = targets.map((target: Node | null) => target && stateOf(target, scope)).filter((item: unknown) => !!item) as [string, Binding][];
	if (node.type !== 'CallExpression') return sets;
	// `store.add(…)` on an imported store is a method of its own, not a change to a Set or Map. `store.setView(…)` says that it sets.
	const setter = /^set([A-Z]|$)/.test(calleeName(node)) ? stateOf(node.callee, scope) : undefined;
	return setter && !setter[1].init ? [setter] : sets.filter(([, binding]) => binding.init);
}

function leaves(node: Node): string | undefined {
	const callee = node.type === 'CallExpression' ? path(node.callee) : '';
	const called = node.type === 'CallExpression' ? calleeName(node) : '';
	const to = node.type === 'AssignmentExpression' && /(^|\.)location(\.href)?$/.test(path(node.left)) ? node.right
		: callee === 'goto' || /(^|\.)location\.(assign|replace)$/.test(callee) ? node.arguments[0] : undefined;
	// Nobody who has signed out still wants the page they were on.
	if ((to && to.value !== '/login') || /^(push|replace)State$/.test(called)) return 'leaves the page';
	if (PLAYS.has(called)) return 'starts a song';
	if (QUEUES.has(called)) return 'adds to the queue';
}

/** What each part of `test` came out as, as far as `value`, the outcome of the whole test, says. */
function known(test: Node, value: boolean): [part: Node, value: boolean][] {
	test = bare(test);
	if (test.type === 'UnaryExpression' && test.operator === '!') return known(test.argument, !value);
	if (test.type === 'LogicalExpression' && test.operator === (value ? '&&' : '||')) return [...known(test.left, value), ...known(test.right, value)];
	return [[test, value]];
}

const isEmpty = (node: Node) => node.type === 'Literal' || path(node) === 'undefined';

/** Does `test` coming out as `value` say that the work is still wanted? What belongs to this run of the function, in `own`, cannot. */
function current(test: Node, value: boolean, scope: Scope, own?: Scope, depth = 0): boolean {
	const outer = (node: Node) => {
		const binding = node.type === 'Identifier' ? lookup(scope, node.name) : undefined;
		return node.type === 'MemberExpression' || (!!binding?.mutable && binding.scope !== own);
	};
	return known(test, value).some(([part, is]) => {
		if (part.type === 'MemberExpression') return part.property.name === 'aborted' && !is;
		if (part.type === 'Identifier') return outer(part);
		if (part.type === 'BinaryExpression' && /^[!=]==?$/.test(part.operator)) {
			const sides = [bare(part.left), bare(part.right)];
			// `key() !== shown` reads the key again, so either outcome is about now.
			const again = sides.some((side) => side.type === 'CallExpression' && !side.arguments.length);
			return (again || part.operator.startsWith('=') === is) && !sides.some(isEmpty) && sides.some(outer);
		}
		if (part.type !== 'CallExpression') return false;
		if ((is ? /(current|latest)$/i : /stale$/i).test(calleeName(part))) return true;
		const check = lookup(scope, path(part.callee));
		if (!isFunction(check?.init) || depth > 2) return false;
		const { body } = check.init;
		const answer = body.type === 'BlockStatement' ? body.body.find((statement: Node) => statement.type === 'ReturnStatement')?.argument : body;
		return !!answer && current(answer, is, check.scope, undefined, depth + 1);
	});
}

/** `import()` gives the same every time, and `tick()` only waits for this page to draw. */
const settles = (node: Node) => bare(node).type === 'ImportExpression' || (bare(node).type === 'CallExpression' && path(bare(node).callee) === 'tick');
const waits = (node: Node): boolean => (node.type === 'AwaitExpression' && !settles(node.argument)) || node.await === true || (!isFunction(node) && children(node).some(waits));

/** A component, or a module as the script of one, so that both parse the same. */
export function read(source: string, filename: string): { text: string; ast: Node } {
	// A string with a closing script tag would end the script early. Same length, so lines stay right.
	const text = filename.endsWith('.svelte') ? source : `<script lang="ts">${source.replaceAll('</script', '<_script')}</script>`;
	return { text, ast: parse(text, { modern: true, filename }) as unknown as Node };
}

export function lateWrites(source: string, filename: string): LateWrite[] {
	if (!/\bawait\b|\.(then|catch|finally)\(/.test(source)) return [];
	const { text, ast } = read(source, filename);
	const writes: Write[] = [];
	const found = new Map<number, string>();
	const setters = new Map<Binding, Set<Node | undefined>>();
	const awaited = new WeakSet<Node>();

	/** Follows `fn` from `start`, and records what it does after a wait. */
	function follow(fn: Fn, outer: Scope, start: Point, via: Node | undefined, seen: ReadonlySet<Node>): void {
		const scope = scopeOf(fn.body, fn.params, outer);
		const guards = new Set<Binding>();

		const act = (node: Node, point: Point): Point => {
			// An awaited call to an imported store is left alone. This does not show that the store checks its own answer.
			const sets = changed(node, scope).filter(([, binding]) => binding.init || !awaited.has(node));
			const does = leaves(node);
			if (point.waited && !point.ended) {
				for (const [name, binding] of sets) writes.push({ binding, name, at: via ?? node, point });
				if (does && !point.checked) found.set((via ?? node).start, does);
			}
			return point.checked && sets.some(([, binding]) => guards.has(binding)) ? { ...point, alone: true } : point;
		};
		const all = (nodes: (Node | null | undefined)[], point: Point) => nodes.reduce((at: Point, node) => (node ? visit(node, at) : at), point);
		const join = (a: Point, b: Point): Point => (a.ended ? b : b.ended ? a : { checked: a.checked && b.checked, waited: a.waited || b.waited, failed: a.failed && b.failed, alone: a.alone && b.alone, ended: false });
		const when = (test: Node, value: boolean, point: Point): Point => (current(test, value, scope, scope) ? { ...point, checked: true } : point);
		/** `if (busy) return` and `if (busy.has(id)) return`: `busy` is what the test found free. */
		const free = (part: Node): Binding | undefined => {
			if (part.type === 'BinaryExpression' && [part.left, part.right].some((side) => isEmpty(bare(side)))) part = isEmpty(bare(part.left)) ? part.right : part.left;
			if (part.type === 'CallExpression' && calleeName(part) === 'has') part = bare(part.callee).object;
			return stateOf(part, scope)?.[1];
		};

		function visit(node: Node, point: Point): Point {
			if (isFunction(node)) return point;
			if (LOOPS.has(node.type)) {
				const at = all([node.init, node.right, node.test], point);
				const first = visit(node.body, node.await ? { ...at, checked: false, waited: true } : at);
				// The second time round, the first has already waited.
				if (first.waited && !at.waited) visit(node.body, { ...first, ended: false });
				return { ...join(at, first), ended: false };
			}
			switch (node.type) {
				case 'AwaitExpression': {
					awaited.add(bare(node.argument));
					const at = visit(node.argument, point);
					return waits(node) ? { ...at, checked: false, waited: true } : at;
				}
				case 'BlockStatement':
					return all(node.body, point);
				case 'ReturnStatement': case 'ThrowStatement': case 'BreakStatement': case 'ContinueStatement':
					return { ...all([node.argument], point), ended: true };
				case 'IfStatement': case 'ConditionalExpression': {
					const at = visit(node.test, point);
					const yes = visit(node.consequent, when(node.test, true, at));
					const no = all([node.alternate], when(node.test, false, at));
					if (yes.ended && at.checked) for (const guard of known(node.test, false).map(([part]) => free(part))) if (guard) guards.add(guard);
					return join(yes, no);
				}
				case 'LogicalExpression': {
					const at = visit(node.left, point);
					return join(at, visit(node.right, node.operator === '??' ? at : when(node.left, node.operator === '&&', at)));
				}
				case 'TryStatement': {
					const tried = visit(node.block, point);
					const after = (parts: Node[], failed: boolean): Point => (parts.some(waits) ? { ...point, checked: false, waited: true, failed } : point);
					const caught = node.handler ? visit(node.handler.body, after([node.block], true)) : { ...point, ended: true };
					const done = join(tried, caught);
					if (!node.finalizer) return done;
					const last = visit(node.finalizer, after([node.block, node.handler].filter(isNode), false));
					return last.ended ? last : { ...done, checked: done.checked || last.checked };
				}
				case 'SwitchStatement': {
					const at = visit(node.discriminant, point);
					return node.cases.reduce((ends: Point, item: Node) => join(ends, { ...all(item.consequent, at), ended: false }), at);
				}
				case 'AssignmentExpression': case 'UpdateExpression': case 'CallExpression': {
					const at = act(node, all(children(node), point));
					if (node.type !== 'CallExpression') return at;
					if (calleeName(node) === 'throwIfAborted') return { ...at, checked: true };
					const local = lookup(scope, path(node.callee));
					if (isFunction(local?.init) && !seen.has(local.init) && at.waited && !at.checked && !at.ended)
						follow(local.init, local.scope, at, via ?? node, new Set([...seen, local.init]));
					return at;
				}
				default:
					return all(children(node), point);
			}
		}
		visit(fn.body, start);
	}

	function walk(node: Node, scope: Scope, mount: Node | undefined, start?: Point): void {
		for (const [, binding] of node.type === 'BindDirective' ? [stateOf(node.expression, scope)].filter((item) => !!item) : changed(node, scope)) {
			setters.set(binding, (setters.get(binding) ?? new Set()).add(mount));
		}
		if (isFunction(node)) {
			if (node.async || start) follow(node, scope, start ?? { checked: true, waited: false, failed: false, alone: false, ended: false }, undefined, new Set([node]));
			const inner = scopeOf(node.body, node.params, scope);
			return children(node).forEach((child) => walk(child, inner, mount));
		}
		const callee = node.type === 'CallExpression' ? bare(node.callee) : undefined;
		const name = callee?.type === 'MemberExpression' && !settles(callee.object) ? callee.property.name : undefined;
		for (const child of children(node)) {
			const at: number = name && ['then', 'catch', 'finally'].includes(name) ? node.arguments.indexOf(child) : -1;
			walk(child, scope, mount ?? (path(callee ?? node) === 'onMount' && isFunction(child) ? child : undefined),
				at < 0 ? undefined : { checked: false, waited: true, failed: name === 'catch' || at === 1, alone: false, ended: false });
		}
	}

	const scripts = [ast.module, ast.instance].filter(isNode).map((script) => script.content);
	walk(ast, scopeOf({ type: 'Program', start: 0, end: 0, body: scripts }, []), undefined);

	// A late failure did happen, so state that only failures set is left alone.
	const answers = new Set(writes.filter(({ point }) => !point.failed).map(({ binding }) => binding));
	for (const { binding, name, at, point } of writes) {
		const mounts = setters.get(binding);
		// One `onMount` callback runs once, so it cannot overwrite a newer answer.
		const once = mounts?.size === 1 && !mounts.has(undefined);
		if (!point.checked && !point.alone && !once && answers.has(binding) && !found.has(at.start)) found.set(at.start, `sets \`${name}\``);
	}
	return [...found].sort(([a], [b]) => a - b).map(([at, does]) => ({ line: text.slice(0, at).split('\n').length, does }));
}
