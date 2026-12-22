<script lang="ts">
	import '#lib/design/page.css';
	import { install } from '#lib/shell/install.svelte.js';
	import { t } from '#lib/settings/preferences.svelte.js';
</script>

<svelte:head>
	<title>{t('install.title')} — NNTune</title>
</svelte:head>

<main class="nt-page" id="main-content">
	<h1 class="nt-workbench-title">{t('install.title')}</h1>
	<p>{t('install.intro')}</p>

	{#if install.installed}
		<p role="status">{t('install.done')}</p>
	{:else if install.ready}
		<button type="button" class="nt-button" onclick={() => void install.prompt()}>{t('install.button')}</button>
	{:else}
		<p>{t('install.manual')}</p>
		<ul class="nt-rows" role="list">
			<li class="nt-row">{t('install.ios')}</li>
			<li class="nt-row">{t('install.android')}</li>
			<li class="nt-row">{t('install.desktop')}</li>
			<li class="nt-row">{t('install.mac')}</li>
			<li class="nt-row">{t('install.firefox')}</li>
		</ul>
	{/if}
</main>
