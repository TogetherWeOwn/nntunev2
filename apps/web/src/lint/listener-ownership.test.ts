import { expect, test } from 'vitest';
import { listenerViolations } from './listener-ownership.js';

const sources = import.meta.glob<string>(
	['/src/**/*.{svelte,ts}', '!/src/**/*.test.ts', '!/src/**/*.d.ts', '!/src/lint/**'],
	{ query: '?raw', import: 'default', eager: true }
);

const FIX = `Every listener read and playable action must go through src/lib/listener so an account switch replaces the whole listener owner at once.`;

test('every page, component and store goes through the single listener owner', () => {
	const found = Object.entries(sources).flatMap(([file, source]) =>
		listenerViolations(source, file).map(({ line, rule, message }) => `apps/web${file}:${line} [${rule}] ${message}`)
	);
	expect(found, FIX).toEqual([]);
});

const rules = (source: string, file = '/src/routes/example/+page.svelte') =>
	listenerViolations(source, file).map((item) => item.rule);

test('#3337 and #3348: catches ad-hoc auth-fence wiring and bare ApiClient construction in pages', () => {
	const daylistMistake = `<script lang="ts">
		import { ApiClient } from '#lib/api/client.js';
		import { AUTH_LOCK, captureAuthFence } from '#lib/auth-fence.js';
		const client = new ApiClient({ baseUrl: '' });
		void AUTH_LOCK;
		void captureAuthFence;
		void client;
	</script>`;
	expect(rules(daylistMistake, '/src/routes/daylist/+page.svelte')).toEqual([
		'bypass-listener-owner',
		'bypass-listener-owner',
		'bypass-listener-owner'
	]);

	const albumMistake = `<script lang="ts">
		import { ApiClient } from '#lib/api/client.js';
		import { observeAccountSession } from '#lib/auth-fence.js';
		const account = observeAccountSession(() => {});
		const client = new ApiClient({ baseUrl: '' });
		void account;
		void client;
	</script>`;
	expect(rules(albumMistake, '/src/lib/catalogue/AlbumView.svelte')).toEqual([
		'bypass-listener-owner',
		'bypass-listener-owner'
	]);

	const fixed = `<script lang="ts">
		import { useListenerLoad } from '#lib/listener/index.svelte.js';
		import { readDaylist } from '#lib/catalogue/daylist.js';
		const data = useListenerLoad(() => null, (owner, _k, signal) => readDaylist(owner, 0, signal));
		void data;
	</script>`;
	expect(rules(fixed, '/src/routes/daylist/+page.svelte')).toEqual([]);
});

test('#3355: catches loading listener stores once inside onMount instead of reacting to listener.revision', () => {
	const mistake = `<script lang="ts">
		import { onMount } from 'svelte';
		import { memberSettings } from '../settings/member-settings.svelte.js';
		onMount(() => { void memberSettings.load(); });
	</script>`;
	expect(rules(mistake, '/src/lib/player/AppPlayer.svelte')).toEqual(['onmount-listener-load']);

	const fixed = `<script lang="ts">
		import { untrack } from 'svelte';
		import { listener } from '../listener/index.svelte.js';
		import { memberSettings } from '../settings/member-settings.svelte.js';
		$effect(() => {
			void listener.revision;
			untrack(() => void memberSettings.load());
		});
	</script>`;
	expect(rules(fixed, '/src/lib/player/AppPlayer.svelte')).toEqual([]);
});

test('#3337, #3348, #3362: catches direct media.playCurrent() calls in pages that skip stale-owner reload', () => {
	const mistake = `<script lang="ts">
		function press(player: any, inAlbum: boolean) {
			return inAlbum ? player.media.playCurrent() : undefined;
		}
		void press;
	</script>`;
	expect(rules(mistake, '/src/lib/catalogue/AlbumView.svelte')).toEqual(['direct-play-current']);

	const fixed = `<script lang="ts">
		import { playCollection } from './play.js';
		function press(player: any, tracks: any, inAlbum: boolean) {
			return playCollection(player, tracks, inAlbum);
		}
		void press;
	</script>`;
	expect(rules(fixed, '/src/lib/catalogue/AlbumView.svelte')).toEqual([]);
});

test('catches forging Owned values by cast or importing listener internals outside src/lib/listener', () => {
	const castMistake = `import type { OwnedTrack } from '../catalogue/play.js';
		export const forge = (raw: unknown) => raw as OwnedTrack;
		export const forgeReadonly = (raw: unknown) => raw as readonly OwnedTrack[];
		export const forgeGeneric = (raw: unknown) => raw as Array<OwnedTrack>;`;
	expect(rules(castMistake, '/src/lib/catalogue/bad.ts')).toEqual(['forged-owned', 'forged-owned', 'forged-owned']);

	const nsFenceMistake = `import * as fence from '../auth-fence.js';
		export const x = fence;`;
	expect(rules(nsFenceMistake, '/src/lib/catalogue/bad.ts')).toEqual(['bypass-listener-owner']);

	const importMistake = `import { createListenerOwner } from '../listener/ownership.js';
		export const forge = createListenerOwner;`;
	expect(rules(importMistake, '/src/lib/catalogue/bad.ts')).toEqual(['forged-owned']);

	const testingMistake = `import { createTestListener } from '../listener/testing.js';
		export const forge = createTestListener;`;
	expect(rules(testingMistake, '/src/lib/catalogue/bad.ts')).toEqual(['forged-owned']);

	const fixtureMistake = `import { listener } from '../listener/index.svelte.js';
		export const a = listener.fixtureOwner();
		export const b = listener['fixtureOwner']();`;
	expect(rules(fixtureMistake, '/src/lib/catalogue/bad.ts')).toEqual(['forged-owned', 'forged-owned']);
	expect(rules(fixtureMistake, '/src/lib/library/listing.svelte.ts')).toEqual([]);
});

test('allows the email sign-in helper and non-listener onMount calls without false positives', () => {
	const emailLogin = `
		import { ApiClient } from '#lib/api/client.js';
		const client = new ApiClient({ baseUrl: '' });
		void client.requestMagicLink('member@example.com');`;
	expect(rules(emailLogin, '/src/lib/email-login.ts')).toEqual([]);
	expect(rules(`<script lang="ts">${emailLogin}</script>`, '/src/routes/login/+page.svelte')).toEqual(['bypass-listener-owner']);

	const localPrefsMount = `<script lang="ts">
		import { onMount } from 'svelte';
		import { preferences } from '#lib/settings/preferences.svelte.js';
		onMount(() => { preferences.load(); });
	</script>`;
	expect(rules(localPrefsMount, '/src/routes/settings/+page.svelte')).toEqual([]);

	const demoPlayer = `<script lang="ts">
		function playCurrent() {}
		playCurrent();
	</script>`;
	expect(rules(demoPlayer, '/src/routes/demo/player/+page.svelte')).toEqual([]);
});

test('Save captures its presser in the shared helper, never through page-load acquisition', () => {
	const page = (call: string) => `<script lang="ts">function save() { void ${call}; }</script>`;
	expect(rules(page('saved.toggle(target)'))).toEqual(['unbound-save']);
	expect(rules(page('togglePublicSave({ owner, wasSaved, target, revalidate })'))).toEqual([]);
	const helper = '/src/lib/catalogue/public-save.ts';
	expect(rules('async function save() { return listener.acquire(); }', helper)).toEqual(['unbound-save']);
	expect(rules('async function save() { return listener.forPress(); }', helper)).toEqual([]);
});
