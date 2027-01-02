import { expect, onTestFinished, test } from 'vitest';
import ts from 'typescript';
import { canReplacePaywall, matchesPaywallScope, onPaywall, PLAYER_PAYWALL, withdrawPaywall } from '#lib/billing/paywall-bus.js';
import { paywallFromResponse } from '#lib/billing/planLimit.js';
import type { PaywallModel } from '#lib/billing/planLimit.js';

const sources = import.meta.glob('./+layout.svelte', {
	query: '?raw', import: 'default', eager: true
}) as Record<string, string>;

// Run the layout's subscription with a controlled lazy import.
function subscribeLayout() {
	const script = sources['./+layout.svelte'].split('<script lang="ts">')[1]!.split('</script>')[0]!;
	const parsed = ts.createSourceFile('layout.ts', script, ts.ScriptTarget.Latest, true);
	const effect = parsed.statements.find((statement) => statement.getText(parsed).startsWith('$effect(')
		&& statement.getText(parsed).includes('onPaywall('))!.getText(parsed);
	const compiled = ts.transpileModule(effect.replaceAll(/import\('([^']+)'\)/g, "loadModule('$1')"), {
		compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext }
	}).outputText;
	const modal = Promise.withResolvers<{ default: null }>();
	const bindings = {
		canReplacePaywall, matchesPaywallScope, onPaywall,
		untrack: <T>(read: () => T) => read(),
		$effect: (run: () => () => void) => onTestFinished(run()),
		loadModule: (path: string) => path.endsWith('PaywallModal.svelte')
			? modal.promise : Promise.resolve({ subscribeAuthFenceInvalidation() {} }),
		document: new EventTarget(),
		HTMLElement: class {}
	};
	const read = new Function(...Object.keys(bindings), `
		let pendingPaywall = null, paywall = null, PaywallModal = null, fenceSubscribed = false;
		let lastFocused = null, opener = null;
		function closePaywall() { paywall = null; }
		${compiled}
		return () => paywall;
	`)(...Object.values(bindings)) as () => PaywallModel | null;
	return {
		read,
		async load() {
			modal.resolve({ default: null });
			await modal.promise;
			await Promise.resolve();
		}
	};
}

const actionPrompt = () => paywallFromResponse({ status: 402, headers: new Headers() });
const piecePrompt = (piecePlaying: boolean) => paywallFromResponse({ status: 429, headers: new Headers(), piecePlaying });

test.each([true, false])('a loading action prompt survives a piece refusal and recovery (buffered: %s)', async (buffered) => {
	const layout = subscribeLayout();
	const first = actionPrompt();
	piecePrompt(buffered);
	withdrawPaywall(PLAYER_PAYWALL);
	expect(layout.read()).toBeNull();

	await layout.load();
	expect(layout.read()).toBe(first);
});

test('a visible action prompt survives an exhausted-buffer refusal and recovery', async () => {
	const layout = subscribeLayout();
	const first = actionPrompt();
	await layout.load();
	expect(layout.read()).toBe(first);

	piecePrompt(false);
	await layout.load();
	expect(layout.read()).toBe(first);
	withdrawPaywall(PLAYER_PAYWALL);
	expect(layout.read()).toBe(first);
});

test('recovery clears the visible player prompt', async () => {
	const layout = subscribeLayout();
	const piece = piecePrompt(false);
	await layout.load();
	expect(layout.read()).toBe(piece);

	withdrawPaywall(PLAYER_PAYWALL);
	expect(layout.read()).toBeNull();
});
