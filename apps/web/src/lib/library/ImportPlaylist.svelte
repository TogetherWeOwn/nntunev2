<script lang="ts">
	import '../design/signed-in.css';
	import { onDestroy, tick } from 'svelte';
	import { goto } from '$app/navigation';
	import { ApiError } from '../api/client.js';
	import { playlistClient, type PlaylistClient, type ImportChoice, type ImportPreviewRow } from '../api/playlist-client.js';
	import { listener, type ListenerOwner } from '../listener/index.svelte.js';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { pushToast } from '../shell/toasts.js';
	import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
	import { cleanName, memberPlaylists } from './member-playlists.svelte.js';
	import {
		MAX_IMPORT_ROWS, canLookUp, confirmationRows, lookups, nameKey, parsePlaylistExport, previewRows, rowPicks, sourceOf, type ExportPlaylist, type Pick, type PreviewEntry
	} from './playlist-export.js';

	const CHUNK = 50;
	type Preview = { api: PlaylistClient; receipt: string; playlist: ExportPlaylist; source: string; existing: string | null; entries: PreviewEntry[] };

	let fileInput = $state<HTMLInputElement>();
	let heading = $state<HTMLHeadingElement>();
	let playlists = $state.raw<ExportPlaylist[]>([]);
	let pickedList = $state(0);
	let preview = $state.raw<Preview | null>(null);
	// Only what the member set; every other row's pick follows from it.
	let chosen = $state.raw<ReadonlyMap<number, Pick>>(new Map());
	const picked = $derived(preview ? rowPicks(preview.entries, chosen) : new Map<number, Pick>());
	let busy = $state(false);
	let problem = $state<{ message: string; reference?: string } | null>(null);
	let operation = new AbortController();
	let owner: ListenerOwner | undefined;
	const unsubscribe = listener.onSwitch(clearFile);
	onDestroy(() => { operation.abort(); unsubscribe(); });

	function resetPreview() {
		operation.abort();
		operation = new AbortController();
		chosen = new Map();
		preview = null;
		problem = null;
		busy = false;
	}

	function clearFile() {
		resetPreview();
		owner = undefined;
		playlists = [];
		pickedList = 0;
		if (fileInput) fileInput.value = '';
	}

	function selectList(index: number) {
		if (busy) return;
		resetPreview();
		pickedList = index;
	}

	const counts = $derived.by(() => {
		const entries = preview?.entries ?? [];
		const withSong = entries.filter(({ row, choices }, i) => row.kind === 'song' && choices[picked.get(i) ?? -1]).length;
		return { all: entries.length, withSong, check: entries.filter(({ match }) => match === 'uncertain').length, missing: entries.length - withSong };
	});
	const rows = (n: number) => `${n} ${n === 1 ? 'row' : 'rows'}`;

	async function choose(event: Event) {
		if (busy) return;
		resetPreview();
		playlists = [];
		pickedList = 0;
		const file = (event.currentTarget as HTMLInputElement).files?.[0];
		if (!file) return;
		const { signal } = operation;
		const session = await listener.acquire(signal);
		if (signal.aborted) return;
		if (!session?.isCurrent()) return clearFile();
		owner = session;
		const text = await file.text().catch(() => '');
		if (signal.aborted || !session.isCurrent()) return;
		const found = parsePlaylistExport(text);
		if (!found?.length) {
			problem = { message: 'We couldn’t read every playlist. Unzip your account data and choose the original Playlist1.json file.' };
			return;
		}
		playlists = found;
	}

	async function check() {
		const playlist = playlists[pickedList];
		if (!playlist || busy || !owner?.isCurrent()) return;
		if (playlist.rows.length > MAX_IMPORT_ROWS) return void (problem = { message: `A playlist can hold ${MAX_IMPORT_ROWS} songs. This one has ${playlist.rows.length}.` });
		if (!playlist.rows.length) return void (problem = { message: 'That playlist is empty.' });
		const { signal } = operation;
		busy = true;
		problem = null;
		try {
			const api = playlistClient(owner);
			const source = await sourceOf(playlist);
			const wanted = lookups(playlist.rows);
			const answers = new Map<string, ImportPreviewRow>();
			let existing: string | null = null;
			let receipt = '';
			for (let at = 0; at === 0 || at < wanted.length; at += CHUNK) {
				const part = wanted.slice(at, at + CHUNK);
				const found = await api.previewImport(source, part, signal);
				if (signal.aborted || !owner?.isCurrent()) return;
				if (receipt && receipt !== found.preview) throw new Error('Preview changed');
				receipt = found.preview;
				existing ??= found.playlist_id;
				part.forEach((names, i) => answers.set(nameKey(names), found.rows[i]!));
			}
			if (signal.aborted) return;
			const entries = previewRows(playlist.rows, answers);
			chosen = new Map();
			preview = { api, receipt, playlist, source, existing, entries };
			await tick();
			if (!signal.aborted) heading?.focus();
		} catch (cause) {
			if (signal.aborted) return;
			problem = { message: 'We couldn’t check that playlist. Try again in a moment.', reference: cause instanceof ApiError ? cause.requestId : undefined };
		} finally {
			if (!signal.aborted) busy = false;
		}
	}

	function cancel() {
		resetPreview();
		const { signal } = operation;
		void tick().then(() => { if (!signal.aborted) fileInput?.focus(); });
	}

	async function confirm() {
		if (!preview || busy || preview.playlist !== playlists[pickedList] || !owner?.isCurrent()) return;
		const { signal } = operation;
		const { source, playlist, entries, api, receipt } = preview;
		busy = true;
		try {
			const name = cleanName(playlist.name) || 'Imported playlist';
			const rows = confirmationRows(entries, picked, { source, name, preview: receipt });
			if (!rows) {
				problem = { message: 'This playlist exceeds the 2 MiB import limit. Split it into smaller playlists and try again.' };
				return;
			}
			problem = null;
			const made = await memberPlaylists.importExport(source, name, rows, api, receipt);
			if (!made || signal.aborted || !owner?.isCurrent()) return;
			if (!made.created) pushToast('You already imported this playlist');
			await goto(`/playlist/${made.id}`);
		} finally {
			if (!signal.aborted) busy = false;
		}
	}

	function pick(at: number, value: string) {
		if (!busy) chosen = new Map(chosen).set(at, value === '' ? null : Number(value));
	}
	const place = ({ place, disc_count }: ImportChoice) => (!place ? [] : [disc_count > 1 ? `disc ${place.medium_no}, track ${place.track_no}` : `track ${place.track_no}`]);
	const edition = (choice: ImportChoice) => [
		choice.album, choice.year ?? 'year unknown', `${choice.track_count} ${choice.track_count === 1 ? 'song' : 'songs'}`,
		...(choice.disc_count > 1 ? [`${choice.disc_count} discs`] : []), ...place(choice), ...(choice.country ? [choice.country] : []),
		...(choice.edition_label ? [choice.edition_label] : []),
		choice.available ? 'on NNTune' : 'not on NNTune yet'
	].join(', ');
	// Releases alike in every detail shown may still differ in sound, so each keeps a name of its own.
	const options = (choices: readonly ImportChoice[]) => {
		const labels = choices.map((choice) => `${choice.title}: ${edition(choice)}`);
		return labels.map((label, n) => (labels.indexOf(label) === labels.lastIndexOf(label) ? label : `${label}, release ${choices[n]!.release_mbid.slice(0, 8)}`));
	};
</script>

<main class="nt-workbench-page nt-signed-page import" id="main-content" aria-busy={busy}>
	<h1>Import a playlist</h1>
	<p class="lead">Choose Playlist1.json from your unzipped account data. The file stays on this device. We check the songs in the playlist you pick and save it only when you confirm.</p>
	<div class="pick">
		<label>Playlist file <input bind:this={fileInput} type="file" accept=".json,application/json" onchange={choose} disabled={busy} /></label>
		{#if playlists.length > 1}
			<label>Playlist <select bind:value={() => pickedList, selectList} disabled={busy}>{#each playlists as list, i (i)}<option value={i}>{list.name || 'Untitled'} ({rows(list.rows.length)})</option>{/each}</select></label>
		{/if}
		{#if playlists.length && !preview}<button type="button" class="nt-button" aria-disabled={busy} onclick={check}>{busy ? 'Checking…' : 'Preview'}</button>{/if}
	</div>
	{#if problem}<p class="problem" role="alert">{problem.message}{#if problem.reference} <ErrorReference reference={problem.reference} />{/if}</p>{/if}

	{#if preview}
		<section aria-labelledby="import-preview">
			<h2 id="import-preview" tabindex="-1" bind:this={heading}>{preview.playlist.name || 'Untitled'}</h2>
			<p>{rows(counts.all)}: {counts.withSong} with an edition, {counts.check} to check, {counts.missing} kept without one. Every row keeps its place.</p>
			{#if preview.existing}<p class="note">You already imported this playlist. Importing again opens it. <a href={`/playlist/${preview.existing}`}>Open it now</a></p>{/if}
			{#if !catalogueVisibility.showUnavailable}<p class="note">Songs we don’t have yet stay in the playlist, hidden while <a href="/settings">Show songs we don’t have yet</a> is off.</p>{/if}
			<ol class="rows">
				{#each preview.entries as { row, match, choices, repeatOf }, i (i)}
					{@const choice = choices[picked.get(i) ?? -1]}
					<li>
						<span class="names"><strong>{row.names.title || 'Untitled'}</strong> <span>{[row.names.artist, row.names.album].filter(Boolean).join(' · ')}</span></span>
						<span class="answer">
							{#if row.kind !== 'song'}{row.kind === 'episode' ? 'Podcast episode' : 'Local file'}, kept without a song
							{:else if match === 'uncertain'}
								{#if repeatOf !== null}<span class="repeat">Repeat of row {repeatOf + 1}</span>{/if}
								{#if choices.some((option) => option.place)}<span class="repeat">This edition has the song more than once. The file doesn’t say which, so pick one.</span>{/if}
								<select disabled={busy} aria-label={`Edition for ${row.names.title}, row ${i + 1}`} value={picked.get(i) ?? ''} onchange={(event) => pick(i, event.currentTarget.value)}>
									<option value="">Not sure, keep without a song</option>
									{#each options(choices) as label, n (n)}<option value={n}>{label}</option>{/each}
								</select>
							{:else if repeatOf !== null}Repeat of row {repeatOf + 1}{#if choice}: {edition(choice)}{/if}
							{:else if match === 'matched' && choice}{edition(choice)}
							{:else if !canLookUp(row.names)}Name too long to look up, kept without a song
							{:else}Not in the catalogue, kept without a song{/if}
						</span>
					</li>
				{/each}
			</ol>
			<div class="actions">
				<button type="button" class="nt-button nt-button--ghost" disabled={busy} onclick={cancel}>Cancel</button>
				<button type="button" class="nt-button" aria-disabled={busy} onclick={confirm}>{busy ? 'Importing…' : `Import ${rows(counts.all)}`}</button>
			</div>
		</section>
	{/if}
</main>

<style>
	main.import { display: grid; align-content: start; gap: var(--nt-space-px-16); padding-block: var(--nt-space-px-24); max-inline-size: 60rem; }
	h1, h2, p { margin: 0; }
	.lead, .note { color: var(--nt-fg-muted); }
	.pick { display: flex; flex-wrap: wrap; align-items: end; gap: var(--nt-space-px-12); }
	.pick label { display: grid; gap: var(--nt-space-px-4); }
	section { display: grid; gap: var(--nt-space-px-12); }
	h2:focus { outline: none; }
	h2:focus-visible { outline: 2px solid currentColor; outline-offset: 2px; }
	.rows { display: grid; gap: var(--nt-space-px-4); margin: 0; padding-inline-start: 2.5rem; }
	.rows li { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: var(--nt-space-px-12); padding-block: var(--nt-space-px-8); border-block-end: 1px solid var(--nt-border); }
	.names { display: grid; min-inline-size: 0; }
	.names span, .answer { color: var(--nt-fg-muted); overflow-wrap: anywhere; }
	.answer select { inline-size: 100%; }
	.repeat { display: block; }
	.actions { display: flex; justify-content: flex-end; gap: var(--nt-space-px-12); position: sticky; inset-block-end: calc(var(--nt-tabbar-h) + var(--nt-active-player-h, 0px)); padding-block: var(--nt-space-px-12); background: var(--nt-bg); }
	@media (max-width: 40rem) { .rows li { grid-template-columns: 1fr; } }
</style>
