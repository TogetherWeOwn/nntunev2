import { parse } from 'svelte/compiler';

type Node = { type: string; start: number; end: number } & Record<string, any>;
export type ListenerViolation = { line: number; rule: string; message: string };

const NOT_CODE = new Set(['loc', 'typeAnnotation', 'returnType', 'typeParameters', 'typeArguments']);
const isNode = (value: unknown): value is Node => typeof value === 'object' && value !== null && typeof (value as Node).type === 'string';
const children = (node: Node): Node[] => Object.entries(node).flatMap(([key, value]) =>
	NOT_CODE.has(key) ? [] : Array.isArray(value) ? value.filter(isNode) : isNode(value) ? [value] : []
);

const AUTH_FENCE_SYMBOLS = new Set([
	'captureAuthFence',
	'signInSettled',
	'AUTH_LOCK',
	'observeAccountSession',
	'heldAccountSession',
	'currentListener',
	'subscribeAuthFenceInvalidation'
]);

const AUTH_FENCE_ALLOWED = new Set([
	'/src/lib/auth-fence.ts',
	'/src/lib/listener/index.svelte.ts',
	'/src/lib/api/client.ts',
	'/src/lib/library/refresh.ts',
	'/src/lib/library/listing.svelte.ts',
	'/src/routes/account/billing/+page.ts',
	'/src/routes/account/security/+page.ts'
]);

// These stores coordinate in-flight writes, sign-out and recovery across tabs.
// Only their existing fence operations belong here. Pages load through the listener.
const SESSION_OPERATIONS = new Map<string, readonly string[]>([
	['/src/lib/interactions/opened-by.ts', ['captureAuthFence', 'currentListener', 'heldAccountSession', 'signInSettled']],
	['/src/lib/leave-guard.ts', ['heldAccountSession']],
	['/src/lib/library/member-playlists.svelte.ts', ['AUTH_LOCK', 'heldAccountSession', 'observeAccountSession', 'signInSettled', 'subscribeAuthFenceInvalidation']],
	['/src/lib/library/playlist-menu.ts', ['heldAccountSession']],
	['/src/lib/library/saved.svelte.ts', ['AUTH_LOCK', 'currentListener', 'heldAccountSession', 'observeAccountSession']],
	['/src/lib/library/scope.ts', ['captureAuthFence']],
	['/src/lib/player/registerIdleDevice.ts', ['captureAuthFence', 'heldAccountSession']],
	['/src/lib/settings/hidden.svelte.ts', ['observeAccountSession']],
	['/src/lib/settings/member-settings.svelte.ts', ['observeAccountSession']],
	['/src/lib/settings/taste-exclusions.svelte.ts', ['observeAccountSession']],
	['/src/lib/shell/resume-sign-out.ts', ['signInSettled', 'subscribeAuthFenceInvalidation']]
]);

const API_CLIENT_ALLOWED = new Set([
	'/src/lib/listener/index.svelte.ts',
	'/src/lib/listener/testing.ts',
	'/src/lib/api/client.ts',
	'/src/lib/api/playlist-client.ts',
	'/src/lib/email-login.ts',
	'/src/lib/passkey-login.ts',
	'/src/lib/shell/sign-out.ts',
	'/src/lib/library/library-track-likes.svelte.ts',
	'/src/lib/library/MoveFavorites.svelte',
	'/src/lib/library/session-verification.ts',
	'/src/lib/player/browserPlaybackSession.ts',
	'/src/lib/player/connect.svelte.ts',
	'/src/routes/signup/+page.svelte',
	'/src/routes/auth/magic/+page.svelte',
	'/src/routes/account/security/+page.svelte',
	'/src/routes/account/security/+page.ts'
]);

const OWNED_TYPE_NAMES = new Set([
	'Owned',
	'OwnedTrack',
	'OwnedTrackRow',
	'OwnedRadioSeed',
	'OwnedMix',
	'OwnedMixes',
	'OwnedDaylist',
	'OwnedArtistDetail',
	'OwnedAlbumDetail'
]);

const LISTENER_STORES = new Set([
	'memberSettings',
	'hidden',
	'tasteExclusions',
	'memberPlaylists',
	'likedCount',
	'catalogueVisibility',
	'mixes',
	'saved'
]);

const STORE_LOAD_METHODS = new Set(['load', 'refresh', 'playableOnly', 'acquire']);

function normalizePath(filename: string): string {
	const normalized = filename.replaceAll('\\', '/');
	const index = normalized.indexOf('/src/');
	if (index >= 0) return normalized.slice(index);
	return normalized.startsWith('src/') ? `/${normalized}` : normalized;
}

function typeRefName(node: Node | undefined): string {
	if (!node) return '';
	if (node.type === 'TSTypeOperator' || node.type === 'TSParenthesizedType') return typeRefName(node.typeAnnotation);
	if (node.type === 'TSTypeReference') {
		const name = node.typeName?.type === 'Identifier'
			? node.typeName.name
			: node.typeName?.type === 'TSQualifiedName'
				? node.typeName.right?.name ?? ''
				: '';
		if (OWNED_TYPE_NAMES.has(name)) return name;
		for (const param of node.typeArguments?.params ?? node.typeParameters?.params ?? []) {
			const nested = typeRefName(param);
			if (nested) return nested;
		}
		return '';
	}
	if (node.type === 'TSArrayType') return typeRefName(node.elementType);
	return '';
}

function lineAt(text: string, offset: number): number {
	return text.slice(0, offset).split('\n').length;
}

export function listenerViolations(source: string, filename: string): ListenerViolation[] {
	const file = normalizePath(filename);
	if (file.endsWith('.test.ts') || file.endsWith('.fixture.ts') || file.endsWith('.d.ts') || file.startsWith('/src/lint/')) return [];

	const text = file.endsWith('.svelte') ? source : `<script lang="ts">${source.replaceAll('</script', '<_script')}</script>`;
	const ast = parse(text, { modern: true, filename: file }) as unknown as Node;
	const violations: ListenerViolation[] = [];
	const inListener = file.startsWith('/src/lib/listener/');
	const inPlayer = file.startsWith('/src/lib/player/') || file === '/src/lib/catalogue/play.ts' || file === '/src/lib/library/play-rows.ts';

	const record = (offset: number, rule: string, message: string) => {
		violations.push({ line: lineAt(text, offset), rule, message });
	};

	const specifierName = ({ imported, local }: Node): string => imported?.name ?? local?.name ?? '';

	function walk(node: Node, insideOnMount: boolean): void {
		if (node.type === 'ImportDeclaration') {
			const spec: string = node.source?.value ?? '';
			const imported = (node.specifiers ?? []).map(specifierName);

			if (/\/auth-fence(\.js|\.ts)?$/.test(spec) && !AUTH_FENCE_ALLOWED.has(file)) {
				for (const item of node.specifiers ?? []) {
					if (item.type === 'ImportNamespaceSpecifier') {
						record(
							node.start,
							'bypass-listener-owner',
							'imports `*` from auth-fence; acquire the listener through src/lib/listener (useListenerLoad or listener.acquire)'
						);
						continue;
					}
					const name = specifierName(item);
					if (AUTH_FENCE_SYMBOLS.has(name) && !SESSION_OPERATIONS.get(file)?.includes(name)) {
						record(
							node.start,
							'bypass-listener-owner',
							`imports \`${name}\` from auth-fence; acquire the listener through src/lib/listener (useListenerLoad or listener.acquire)`
						);
					}
				}
			}

			if (!inListener && (/\/listener\/testing(\.js|\.ts)?$/.test(spec) || imported.includes('createListenerOwner'))) {
				record(
					node.start,
					'forged-owned',
					'imports listener internals outside src/lib/listener; load playable data through listener.acquire or useListenerLoad'
				);
			}
			return;
		}

		if (node.type === 'NewExpression' && !API_CLIENT_ALLOWED.has(file)) {
			const callee = node.callee;
			const name = callee?.type === 'Identifier' ? callee.name : '';
			if (name === 'ApiClient' || name === 'PlaylistClient') {
				record(
					node.start,
					'bypass-listener-owner',
					`constructs \`new ${name}\` directly; use owner.api, owner.boundApi(binding), or playlistClient(owner) from src/lib/listener`
				);
			}
		}

		if (!inListener && node.type === 'TSAsExpression') {
			const target = typeRefName(node.typeAnnotation);
			if (OWNED_TYPE_NAMES.has(target)) {
				record(
					node.start,
					'forged-owned',
					`casts to \`${target}\`; load playable data through listener (src/lib/listener) or transform with deriveOwned instead of casting`
				);
			}
		}

		if (!inListener && file !== '/src/lib/library/listing.svelte.ts' && node.type === 'CallExpression') {
			const callee = node.callee;
			const isFixture =
				callee?.type === 'MemberExpression' &&
				((!callee.computed && callee.property?.name === 'fixtureOwner') ||
					(callee.computed && callee.property?.type === 'Literal' && callee.property.value === 'fixtureOwner'));
			if (isFixture) {
				record(
					node.start,
					'forged-owned',
					'calls `.fixtureOwner()` outside src/lib/library/listing.svelte.ts; acquire the listener through useListenerLoad or listener.acquire'
				);
			}
		}

		if (node.type === 'CallExpression' && node.callee?.type === 'MemberExpression') {
			const { object, property, computed } = node.callee;
			const method = computed ? property.value : property.name;
			if (file.endsWith('.svelte') && object.name === 'saved' && method === 'toggle') {
				record(node.start, 'unbound-save', 'use togglePublicSave so Save checks who pressed before changing the library');
			}
			if (file === '/src/lib/catalogue/public-save.ts' && object.name === 'listener' && method === 'acquire') {
				record(node.start, 'unbound-save', 'use listener.forPress() for Save so a pending sign-in cannot take the press');
			}
		}

		if (!inPlayer && node.type === 'CallExpression') {
			const callee = node.callee;
			if (callee?.type === 'MemberExpression' && !callee.computed && callee.property?.name === 'playCurrent') {
				record(
					node.start,
					'direct-play-current',
					'calls `.playCurrent()` directly outside player/play helpers; use playCollection(player, tracks, inCollection) or playRowCollection(player, rows, inCollection) so stale clicks reload for the new listener'
				);
			}
		}

		if (insideOnMount && node.type === 'CallExpression') {
			const callee = node.callee;
			if (
				callee?.type === 'MemberExpression' &&
				!callee.computed &&
				callee.object?.type === 'Identifier' &&
				LISTENER_STORES.has(callee.object.name) &&
				STORE_LOAD_METHODS.has(callee.property?.name)
			) {
				record(
					node.start,
					'onmount-listener-load',
					`calls \`${callee.object.name}.${callee.property.name}()\` inside onMount; load listener stores inside \`$effect(() => { void listener.revision; untrack(() => ...); })\` or useListenerLoad so account switches reload`
				);
			}
		}

		const enteringOnMount =
			node.type === 'CallExpression' &&
			node.callee?.type === 'Identifier' &&
			node.callee.name === 'onMount';

		for (const child of children(node)) {
			walk(child, insideOnMount || enteringOnMount);
		}
	}

	walk(ast, false);
	return violations;
}
