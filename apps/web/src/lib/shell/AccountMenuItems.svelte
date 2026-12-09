<script lang="ts">
	import { goto } from '$app/navigation';
	import Icon from '../design/Icon.svelte';
	import { install } from './install.svelte.js';
	import { shortcutsRequest } from './shortcuts-request.svelte.js';
	import { t } from '../settings/preferences.svelte.js';

	type Appearance = 'system' | 'light' | 'dark';
	const APPEARANCE_CHOICES = [['system', 'System'], ['light', 'Light'], ['dark', 'Dark']] as const;

	// The items of the root layout's account menu. The layout owns the open/close and focus handling;
	// this module loads only on member routes so signed-out pages skip the message catalogues.
	let { appearance, choose, signOut, signingOut, accountCurrent, settingsCurrent, close }: {
		appearance: Appearance;
		choose: (value: Appearance) => void;
		signOut: () => void;
		signingOut: boolean;
		accountCurrent: boolean;
		settingsCurrent: boolean;
		close: () => void;
	} = $props();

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
		if (!settingsCurrent) void goto('/settings');
	}
</script>

<a role="menuitem" href="/account/billing" aria-current={accountCurrent ? 'page' : undefined}>{t('menu.account')}</a>
<a role="menuitem" href="/settings" aria-current={settingsCurrent ? 'page' : undefined}>{t('menu.settings')}</a>
{#if !install.installed}
	<a role="menuitem" href="/install" onclick={installClick}>{t('menu.install')}</a>
{/if}
<a role="menuitem" href="/settings" onclick={shortcutsClick}>{t('menu.shortcuts')}</a>
<a role="menuitem" href="https://github.com/TogetherWeOwn/nntunev2/blob/main/docs/user/faq.md" target="_blank" rel="noopener noreferrer" onclick={() => close()}>{t('menu.help')}</a>
<a role="menuitem" href="mailto:support@nntune.com" onclick={() => close()}>{t('menu.support')}</a>
<div class="group" role="group" aria-label="Appearance">
	<span aria-hidden="true">Appearance</span>
	{#each APPEARANCE_CHOICES as [value, label] (value)}
		<button type="button" role="menuitemradio" aria-checked={appearance === value} onclick={() => choose(value)}>
			{label}{#if appearance === value}<Icon name="check" size={16} />{/if}
		</button>
	{/each}
</div>
<button type="button" role="menuitem" onclick={signOut} disabled={signingOut}>{t('menu.signOut')}</button>

<style>
	[role^='menuitem'] {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--nt-space-3);
		cursor: pointer;
		padding: var(--nt-space-2);
		border: 0;
		border-radius: var(--nt-radius);
		background: transparent;
		color: var(--nt-fg);
		text-align: start;
		text-decoration: none;
		font: inherit;
	}
	[role^='menuitem']:not(:disabled):hover { background: var(--nt-shell-hover); }
	.group {
		display: flex;
		flex-direction: column;
		margin-block: var(--nt-space-1);
		padding-block: var(--nt-space-1);
		border-block: 1px solid var(--nt-border);
	}
	.group > span { padding-inline: var(--nt-space-2); color: var(--nt-fg-muted); font-size: var(--nt-text-xs); }
	[role='menuitem'][aria-current='page'] {
		font-weight: 600;
		text-decoration: underline;
	}
</style>
