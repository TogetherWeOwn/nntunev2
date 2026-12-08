<script lang="ts">
	import '#lib/design/signed-in.css';
	import {
		attributionInventory,
		validateAttributionInventory,
		type Attribution
	} from '#lib/attributions/index.js';
	import { APP_VERSION } from '#lib/version.js';
	import { BUILD_SHA, isBuildShaKnown } from '#lib/build.js';
	import LyricsRemovalNotice from '#lib/shell/LyricsRemovalNotice.svelte';
	import { getShellAppearance } from '#lib/shell/appearance.js';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';
	import { onMount } from 'svelte';

	const appearanceControl = getShellAppearance()?.();
	import PrivateListening from '#lib/player/PrivateListening.svelte';
	import { PUBLIC_BROWSER_PLAYBACK } from '$app/env/public';

	let settled = $state(false);
	let saveFailed = $state(false);
	onMount(() => void catalogueVisibility.playableOnly().then(() => (settled = true)));
	async function toggle() {
		saveFailed = !(await catalogueVisibility.set(!catalogueVisibility.showUnavailable));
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

<main class="nt-workbench-page nt-signed-page nt-signed-page--compact" id="main-content">
	<h1 class="nt-workbench-title">Settings</h1>

	<section aria-labelledby="settings-appearance-heading">
		<h2 class="nt-workbench-heading" id="settings-appearance-heading">Appearance</h2>
		<p>Applies to this browser.</p>
		{@render appearanceControl?.()}
	</section>

	<section aria-labelledby="settings-catalogue-heading">
		<h2 class="nt-workbench-heading" id="settings-catalogue-heading">Catalogue</h2>
		<div class="row">
			<div>
				<label for="show-unavailable" id="show-unavailable-label">Show songs we don’t have yet</label>
				<p id="show-unavailable-hint">Turn off to see only songs you can play right now. Songs we don’t have stay hidden, with no Request buttons.</p>
			</div>
			<button type="button" class="switch" id="show-unavailable" role="switch" aria-checked={catalogueVisibility.showUnavailable}
				aria-labelledby="show-unavailable-label" aria-describedby="show-unavailable-hint" disabled={!catalogueVisibility.loaded} onclick={toggle}><span></span></button>
		</div>
		{#if settled && !catalogueVisibility.loaded}
			<p role="alert">We couldn’t load this setting. Reload the page to try again.</p>
		{:else if saveFailed}
			<p role="alert">We couldn’t save this setting. Try again.</p>
		{/if}
	</section>

	<section aria-labelledby="settings-library-heading">
		<h2 class="nt-workbench-heading" id="settings-library-heading">Your Library</h2>
		<p>Your saved albums, artists and playlists and your recent searches stay on this device and are never uploaded.</p>
		<ul class="nt-signed-list" role="list">
			<li><a href="/library">Open Your Library</a></li>
			<li><a href="/library/liked">Open Liked Songs</a></li>
			<li><a href="/library/recent">Open Recent searches</a></li>
		</ul>
	</section>

	{#if PUBLIC_BROWSER_PLAYBACK}<PrivateListening />{/if}

	<section aria-labelledby="settings-account-heading">
		<h2 class="nt-workbench-heading" id="settings-account-heading">Account</h2>
		<p>Plan, provider and sign-in settings live in your account.</p>
		<ul class="nt-signed-list" role="list">
			<li><a href="/account/billing">Open Account</a></li>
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
			<ul class="nt-signed-list" role="list">
				{#each licenceEntries as entry (entry.id)}
					{@render attributionEntry(entry)}
				{/each}
			</ul>

			{#if dataEntries.length > 0}
				<h3 id="settings-about-sources-heading">Data sources</h3>
				<ul class="nt-signed-list" role="list">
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
	.row { display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-px-16); }
	.row label { font-weight: var(--nt-weight-strong); }
	.row p { margin: var(--nt-space-px-4) 0 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.row button.switch { flex: none; position: relative; inline-size: 2.75rem; min-block-size: 0; block-size: 1.5rem; padding: 0; border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint-press); box-shadow: inset 0 0 0 1px var(--nt-fg-muted); cursor: pointer; transition: background-color 120ms; }
	.row button.switch:hover:enabled { background: var(--nt-surface-tint-press); }
	.row button.switch[aria-checked='true'], .row button.switch[aria-checked='true']:hover:enabled { background: var(--nt-accent); box-shadow: none; }
	.row button.switch:focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
	.row button.switch:disabled { cursor: default; }
	.switch span { position: absolute; inset-block-start: 0.1875rem; inset-inline-start: 0.1875rem; inline-size: 1.125rem; block-size: 1.125rem; border-radius: 50%; background: var(--nt-fg); transition: transform 120ms; }
	.switch[aria-checked='true'] span { background: var(--nt-accent-fg); transform: translateX(1.25rem); }
	@media (prefers-reduced-motion: reduce) { .row button.switch, .switch span { transition: none; } }
</style>
