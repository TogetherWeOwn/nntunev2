<script lang="ts">
	import { goto } from '$app/navigation';
	import { install } from './install.svelte.js';
	import { shortcutsRequest } from './shortcuts-request.svelte.js';
	import { t } from '../settings/preferences.svelte.js';

	let { close, onSettings }: { close: () => void; onSettings: boolean } = $props();

	const ordinary = (event: MouseEvent) =>
		event.button === 0 && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey;

	// Chromium offers its own install dialog; every other browser follows the link to the manual steps.
	function installClick(event: MouseEvent): void {
		if (!install.ready || !ordinary(event)) return;
		event.preventDefault();
		close();
		void install.prompt();
	}

	// The shortcuts dialog lives on Settings.
	function shortcutsClick(event: MouseEvent): void {
		if (!ordinary(event)) return;
		event.preventDefault();
		close();
		shortcutsRequest.ask();
		if (!onSettings) void goto('/settings');
	}
</script>

{#if !install.installed}
	<a role="menuitem" href="/install" onclick={installClick}>{t('menu.install')}</a>
{/if}
<a role="menuitem" href="/settings" onclick={shortcutsClick}>{t('menu.shortcuts')}</a>
<a role="menuitem" href="https://github.com/TogetherWeOwn/nntunev2/blob/main/docs/user/faq.md" target="_blank" rel="noopener noreferrer" onclick={() => close()}>{t('menu.help')}</a>
<a role="menuitem" href="mailto:support@nntune.com" onclick={() => close()}>{t('menu.support')}</a>
