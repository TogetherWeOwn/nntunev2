<script lang="ts">
	import '#lib/design/page.css';
	import {
		attributionInventory,
		validateAttributionInventory,
		type Attribution
	} from '#lib/attributions/index.js';
	import { APP_VERSION } from '#lib/version.js';
	import { BUILD_SHA, isBuildShaKnown } from '#lib/build.js';
	import LyricsRemovalNotice from '#lib/shell/LyricsRemovalNotice.svelte';
	import { getShellAppearance } from '#lib/shell/appearance.js';
	import { STREAMING_QUALITIES, type StreamingQuality, type MemberSettings } from '#lib/api/client.js';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';
	import { preferences, t } from '#lib/settings/preferences.svelte.js';
	import SwitchRow from '#lib/settings/SwitchRow.svelte';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import { LOCALES, isLocale } from '#lib/i18n/messages.js';
	import { onMount, untrack } from 'svelte';
	import { shortcutsRequest } from '#lib/shell/shortcuts-request.svelte.js';
	import HiddenSettings from '#lib/settings/HiddenSettings.svelte';
	import PlaybackSettings from '#lib/settings/PlaybackSettings.svelte';
	import PrivateListening from '#lib/player/PrivateListening.svelte';
	import { PUBLIC_BROWSER_PLAYBACK } from '$app/env/public';
	import { memberSettings } from '#lib/settings/member-settings.svelte.js';

	const appearanceControl = getShellAppearance()?.();

	let settled = $state(false);
	let saveFailed = $state(false);
	const tools = (() => { try { return getAppPlayer().tools; } catch { return undefined; } })();
	onMount(() => {
		preferences.load();
		void catalogueVisibility.playableOnly().then(() => (settled = true));
	});
	// The account menu's Keyboard shortcuts entry asks for the dialog.
	$effect(() => {
		if (!shortcutsRequest.pending) return;
		shortcutsRequest.take();
		untrack(() => tools?.openShortcuts());
	});
	async function toggle() {
		saveFailed = !(await catalogueVisibility.set(!catalogueVisibility.showUnavailable));
	}

	const qualities: Record<StreamingQuality, { label: string; hint: string }> = {
		auto: { label: 'Auto', hint: 'Plays the best version we have.' },
		lossless: { label: 'Lossless', hint: 'Always plays the full-quality FLAC.' },
		data_saver: { label: 'Data saver', hint: 'Uses a lighter version when one exists.' }
	};
	let audioFailed = $state(false);
	async function saveAudio(patch: Partial<MemberSettings>) {
		audioFailed = false;
		await memberSettings.update(patch).catch(() => (audioFailed = true));
	}

	// Attribution rendering is a pure function of the shipped inventory:
	// no fetch, loading skeleton or router state. The only failure mode is a
	// failed structural validation, which renders an announced error instead
	// of a partial list. Headings and list spacing follow the existing
	// Settings sections (h2 + paragraph + ul); no new token or component.
	const validationErrors = validateAttributionInventory(attributionInventory);
	// Only active entries render visibly: planned/inactive sources are absent
	// from the page entirely (no "coming soon" or greyed entries) and exist
	// only in the machine-readable JSON provenance below.
	const active = attributionInventory.entries.filter((entry) => entry.status === 'active');
	const licenceEntries = active.filter((entry) => entry.kind !== 'data' && entry.kind !== 'artwork');
	const dataEntries = active.filter((entry) => entry.kind === 'data' || entry.kind === 'artwork');

	// Machine-readable provenance (present only alongside a valid render):
	// the exact serialized inventory the lists below render from, embedded
	// verbatim for consumers that parse the page. `<` is escaped so the
	// payload can never close the script element early. The whole script
	// element is built as one {@html} string because Svelte escapes text
	// interpolations (including {@html}) inside <script> elements, which
	// would HTML-escape the JSON quotes and break consumers.
	const attributionJson = JSON.stringify(attributionInventory).replaceAll('<', '\\u003c');
	const attributionScript =
		`<script type="application/json" id="nntune-attribution-inventory">${attributionJson}<\/script>`;

	// Link labels carry the entry name so repeated links stay distinguishable
	// in link lists (WCAG 2.4.4); MIT is the official licence title, and
	// non-licence provenance pointers are labelled as provenance rather than
	// as a licence grant (see inventory obligations). The Figtree entry
	// carries no licence link here: its "Open Font License" link lives in the
	// Typeface intro sentence, pointing at the shipped same-origin copy.
	function licenceText(entry: Attribution): string {
		if (entry.license === 'MIT') return `MIT License — ${entry.name}`;
		return `Provenance — ${entry.name}`;
	}
</script>

<svelte:head>
	<title>Settings — NNTune</title>
	<meta name="nntune:attributions:schema" content="1" />
</svelte:head>

<main class="nt-page" id="main-content">
	<h1 class="nt-workbench-title">{t('settings.title')}</h1>

	<section aria-labelledby="settings-appearance-heading">
		<h2 class="nt-workbench-heading" id="settings-appearance-heading">{t('menu.appearance')}</h2>
		<p>{t('settings.thisBrowser')}</p>
		{@render appearanceControl?.()}
	</section>

	<section aria-labelledby="settings-language-heading">
		<h2 class="nt-workbench-heading" id="settings-language-heading">{t('settings.language')}</h2>
		<p><label for="settings-language">{t('settings.language.label')}</label></p>
		<select id="settings-language" aria-describedby="settings-language-hint" value={preferences.locale}
			onchange={(event) => { const next = event.currentTarget.value; if (isLocale(next)) preferences.set({ locale: next }); }}>
			{#each LOCALES as [code, name] (code)}<option value={code}>{name}</option>{/each}
		</select>
		<p id="settings-language-hint">{t('settings.language.hint')} {t('settings.thisBrowser')}</p>
	</section>

	<section aria-labelledby="settings-catalogue-heading">
		<h2 class="nt-workbench-heading" id="settings-catalogue-heading">{t('settings.catalogue')}</h2>
		<SwitchRow id="show-unavailable" label={t('settings.catalogue.label')} hint={t('settings.catalogue.hint')}
			checked={catalogueVisibility.showUnavailable} disabled={!catalogueVisibility.loaded} onclick={toggle} />
		{#if settled && !catalogueVisibility.loaded}
			<p role="alert">{t('settings.catalogue.loadFailed')}</p>
		{:else if saveFailed}
			<p role="alert">{t('settings.catalogue.saveFailed')}</p>
		{/if}
	</section>

	<section aria-labelledby="settings-explicit-heading">
		<h2 class="nt-workbench-heading" id="settings-explicit-heading">{t('settings.explicit')}</h2>
		<SwitchRow id="allow-explicit" label={t('settings.explicit.label')} hint={`${t('settings.explicit.hint')} ${t('settings.thisBrowser')}`}
			checked={preferences.explicit} onclick={() => preferences.set({ explicit: !preferences.explicit })} />
	</section>

	<section id="playback" aria-labelledby="settings-playback-heading">
		<h2 class="nt-workbench-heading" id="settings-playback-heading">{t('settings.playback')}</h2>
		<SwitchRow id="autoplay" label={t('settings.autoplay.label')} hint={t('settings.autoplay.hint')}
			checked={memberSettings.value.autoplay} disabled={!memberSettings.loaded}
			onclick={() => saveAudio({ autoplay: !memberSettings.value.autoplay })} />
		<SwitchRow id="show-now-playing" label={t('settings.nowPlaying.label')} hint={`${t('settings.nowPlaying.hint')} ${t('settings.thisBrowser')}`}
			checked={preferences.showNowPlaying} onclick={() => preferences.set({ showNowPlaying: !preferences.showNowPlaying })} />
		<PlaybackSettings />
	</section>

	<section aria-labelledby="settings-audio-heading" data-testid="settings-audio">
		<h2 class="nt-workbench-heading" id="settings-audio-heading">Audio quality</h2>
		<p>Every song plays as lossless FLAC today. We don’t have lighter versions yet, so Data saver changes nothing for now. Your choice is saved and will apply once we do.</p>
		<fieldset disabled={!memberSettings.loaded}>
			<legend>Streaming quality</legend>
			{#each STREAMING_QUALITIES as quality (quality)}
				<label class="choice">
					<input type="radio" name="streaming-quality" value={quality} checked={memberSettings.value.streaming_quality === quality}
						onchange={() => saveAudio({ streaming_quality: quality })} />
					<span>{qualities[quality].label}<small>{qualities[quality].hint}</small></span>
				</label>
			{/each}
		</fieldset>
		<SwitchRow id="mono-audio" label="Mono audio"
			hint="Mixes left and right into one signal, so both ears hear the same sound."
			checked={memberSettings.value.mono_audio} disabled={!memberSettings.loaded}
			onclick={() => saveAudio({ mono_audio: !memberSettings.value.mono_audio })} />
		{#if settled && !memberSettings.loaded}
			<p role="alert">We couldn’t load these settings. Reload the page to try again.</p>
		{:else if audioFailed}
			<p role="alert">We couldn’t save this setting. Try again.</p>
		{/if}
	</section>

	<section aria-labelledby="settings-install-heading">
		<h2 class="nt-workbench-heading" id="settings-install-heading">{t('settings.install')}</h2>
		<p>{t('settings.install.hint')}</p>
		<ul class="nt-rows" role="list">
			<li><a class="nt-row" href="/install">{t('menu.install')}</a></li>
		</ul>
	</section>

	<section aria-labelledby="settings-shortcuts-heading">
		<h2 class="nt-workbench-heading" id="settings-shortcuts-heading">{t('settings.shortcuts')}</h2>
		<p>{t('settings.shortcuts.hint')}</p>
		<button type="button" class="nt-button nt-button--ghost" data-testid="shortcuts-button" aria-haspopup="dialog"
			onclick={(event) => tools?.openShortcuts(event.currentTarget)}>{t('menu.shortcuts')}</button>
	</section>
	<HiddenSettings />

	<section aria-labelledby="settings-library-heading">
		<h2 class="nt-workbench-heading" id="settings-library-heading">Your Library</h2>
		<p>Your saved albums, artists and playlists and your recent searches stay on this device and are never uploaded.</p>
		<ul class="nt-rows" role="list">
			<li><a class="nt-row" href="/library">Open Your Library</a></li>
			<li><a class="nt-row" href="/library/liked">Open Liked Songs</a></li>
			<li><a class="nt-row" href="/library/recent">Open Recently played</a></li>
		</ul>
	</section>

	{#if PUBLIC_BROWSER_PLAYBACK}<PrivateListening />{/if}

	<section aria-labelledby="settings-account-heading">
		<h2 class="nt-workbench-heading" id="settings-account-heading">Account</h2>
		<p>Plan, provider and sign-in settings live in your account.</p>
		<ul class="nt-rows" role="list">
			<li><a class="nt-row" href="/account/billing">Open Account</a></li>
		</ul>
	</section>

	<section aria-labelledby="settings-about-heading" id="about-nntune">
		<h2 class="nt-workbench-heading" id="settings-about-heading">About NNTune</h2>
		<p>Version {APP_VERSION}{isBuildShaKnown(BUILD_SHA) ? ` · build ${BUILD_SHA.slice(0, 7)}` : ''}</p>
		<LyricsRemovalNotice />

		{#if validationErrors.length > 0}
			<p role="alert">Attribution data is unavailable.</p>
		{:else}
			<h3 id="settings-about-licences-heading">Licences</h3>
			<p>NNTune is open source under the <a href="https://github.com/TogetherWeOwn/nntunev2/blob/main/LICENSE">MIT License</a>.</p>
			<p>Typeface: Figtree, SIL <a href="/fonts/OFL.txt">Open Font License</a> 1.1.</p>
			<ul class="nt-rows" role="list">
				{#each licenceEntries as entry (entry.id)}
					{@render attributionEntry(entry)}
				{/each}
			</ul>

			{#if dataEntries.length > 0}
				<h3 id="settings-about-sources-heading">Data sources</h3>
				<ul class="nt-rows" role="list">
					{#each dataEntries as entry (entry.id)}
						{@render attributionEntry(entry)}
					{/each}
				</ul>
			{/if}
		{/if}
	</section>

	{#if validationErrors.length === 0}
		{@html attributionScript}
	{/if}

	{#snippet attributionEntry(entry: Attribution)}
		<li data-attribution-id={entry.id} data-status={entry.status}>
			<strong>{entry.name}</strong> ({entry.license}{entry.package?.version ? ` ${entry.package.version}` : ''})
			<p>{entry.notice}</p>
			<p>
				<a href={entry.sourceUrl}>Source — {entry.name}</a>
				{#if entry.id !== 'figtree'}
					{' · '}
					<a href={entry.licenseUrl}>{licenceText(entry)}</a>
				{/if}
			</p>
		</li>
	{/snippet}
</main>

<style>
	fieldset { display: grid; gap: var(--nt-space-px-8); min-inline-size: 0; margin: 0 0 var(--nt-space-px-16); padding: 0; border: 0; }
	legend { padding: 0; margin-block-end: var(--nt-space-px-8); font-weight: var(--nt-weight-strong); }
	.choice { display: flex; align-items: flex-start; gap: var(--nt-space-px-12); }
	.choice small { display: block; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.choice input[type='radio'] { flex: none; inline-size: 1.25rem; min-block-size: 0; block-size: 1.25rem; margin: var(--nt-space-px-2) 0 0; padding: 0; accent-color: var(--nt-accent); }
	.choice input[type='radio']:focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
</style>
