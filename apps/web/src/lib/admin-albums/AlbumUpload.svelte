<script lang="ts">
	import { onMount } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import Icon from '#lib/design/Icon.svelte';
	import { ApiClient, type AdminTrackRequest } from '#lib/api/client.js';
	import {
		MAX_TRACK_BYTES, albumGuidance, assignFiles, atKey, claimDoubt, completeAlbum, completeFailure, identifyAlbum, identifyFailure,
		judgeClaims, publishedMessage, rankEditions, requestNote, taggedReleases, trackFailure, uploadTrack, wantedOn, type AlbumFile,
		type Identified, type ListedRelease, type ListedTrack, type Selected
	} from '#lib/api/albums.js';
	import { artUrl } from '#lib/library/art.js';
	import { wantedLabel } from '#lib/trackRequests.js';
	import { readFlac, type FlacFile } from './flac.js';
	import { observeAccountSession, type AccountSession as Fence } from '#lib/auth-fence.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import { LIBRARY_AUTH_TRANSITION_KEY } from '#lib/library/cache.js';

	/** `heard` says the page decoded the file's audio, so the recorded originals were searched for it. */
	type Entry = AlbumFile & { file: File; heard: boolean; heldAt?: string };
	type Picked = { file: File; path: string };
	/** `request` is the request the owner is uploading for, if they came from its row, as the queue last read it. It can't change while `publishing`. */
	let { request: forRequest, publishing = $bindable(false), ondismiss, onpublished }: {
		request?: AdminTrackRequest; publishing?: boolean; ondismiss?: () => void; onpublished?: () => void
	} = $props();

	const MAX_FILES = 200;
	const account = observeAccountSession(clear);
	const unavailable = 'Album upload is unavailable. Reload this page to check access again.';
	let request = $state<AbortController>();
	let heading: HTMLHeadingElement;
	let entries = $state.raw<Entry[]>([]);
	let identified = $state.raw<Identified>();
	let skipped = $state(0);
	let edition = $state('');
	let selected = $state<Selected>();
	let chosen = $state<Record<string, string>>({});
	let rows = $state<Record<string, string>>({});
	/** The doubts the owner confirmed the edition despite, by position. A new or changed one asks again; choosing an edition clears them. */
	let confirmed = $state<Record<string, string>>({});
	let over = $state(false);
	let progress = $state('');
	let result = $state('');
	let error = $state('');
	/** Advances on file selection, publication start, and page exit so stale folder listings are ignored. */
	let selection = 0;

	const ranked = $derived(identified ? rankEditions(identified).ranked : []);
	const release = $derived(identified?.releases.find((r) => r.release === edition));
	const used = $derived(new Set(Object.values(chosen).filter(Boolean)));
	const doubts = $derived(release && identified ? doubted(release, identified.releases) : {});
	const unconfirmed = $derived(Object.entries(doubts).some(([key, doubt]) => confirmed[key] !== doubt));
	const blockers = $derived(release ? blocked(release) : []);
	// Activity and publication outcomes first; otherwise, unless an error stands, guidance for what is on screen now.
	const status = $derived(request && !progress ? 'Working…' : progress || result || (identified && !error ? albumGuidance({
		heard: entries.some((e) => e.heard), matched: ranked.some(({ matched }) => matched), selected,
		blockers: blockers.length, skipped
	}) : ''));

	function clear(message = unavailable) {
		selection++;
		if (request && heading?.parentElement?.contains(document.activeElement)) heading.focus();
		request?.abort();
		request = undefined;
		publishing = false;
		progress = result = '';
		error = message;
	}

	onMount(() => {
		const unsubscribe = subscribeLocalAuthTransition(() => clear());
		return () => { account.dispose(); unsubscribe(); clear(''); };
	});

	/** Sends one request inside the account fence; undefined means the session ended before it started. */
	async function send<T>(fence: Fence, attempt: AbortController, work: (client: ApiClient) => Promise<T>) {
		const sent = await fence.run(() => attempt.signal.aborted ? undefined : {
			result: work(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner: fence } }))
		});
		return sent && await sent.result;
	}

	async function begin(): Promise<[Fence, AbortController] | undefined> {
		account.prepare();
		const attempt = new AbortController();
		request = attempt;
		const fence = await account.capture();
		if (!fence || attempt.signal.aborted) {
			if (!attempt.signal.aborted) clear();
			return;
		}
		return [fence, attempt];
	}

	const label = ({ disc, track, title }: ListedTrack) => `Disc ${disc} track ${track}, ${title}`;
	const fileAt = (key: string): Entry | undefined => chosen[key] ? entries[Number(chosen[key])] : undefined;

	function blocked({ tracks }: ListedRelease): string[] {
		const twice = entries.filter((_, i) => Object.values(chosen).filter((v) => v === String(i)).length > 1);
		return [
			...tracks.filter((t) => !t.original).map((t) => `${label(t)}: no original is recorded, so it can’t be checked yet.`),
			...tracks.filter((t) => t.original && !chosen[atKey(t)]).map((t) => `${label(t)}: choose its file.`),
			...twice.map(({ name }) => `${name} is chosen for more than one track.`),
			...(unconfirmed ? ['Confirm the edition below, or correct the files whose tags are marked.'] : [])
		];
	}

	/** What each placed file's tags say against its position, by position, where any disagrees, can't be read or can't be checked. */
	function doubted(release: ListedRelease, listed: ListedRelease[]): Record<string, string> {
		return Object.fromEntries(release.tracks.flatMap((t) => {
			const entry = fileAt(atKey(t));
			const doubt = entry ? claimDoubt(judgeClaims(entry.comments, release, t, listed)) : '';
			return doubt ? [[atKey(t), doubt]] : [];
		}));
	}

	function choose(id: string, by: Selected = 'owner') {
		edition = id;
		selected = by;
		const next = identified?.releases.find((r) => r.release === id);
		const files = next ? assignFiles(entries, next) : {};
		chosen = Object.fromEntries(next?.tracks.map((t) => [atKey(t), String(files[atKey(t)] ?? '')]) ?? []);
		rows = {};
		progress = result = '';
		confirmed = {};
	}

	const titled = ({ comments }: Entry) => {
		const titles = (comments ?? []).filter(([name, value]) => name === 'TITLE' && value.trim()).map(([, value]) => value.trim());
		return titles.length ? ` Tagged “${titles.join('”, “')}”.` : '';
	};

	/** Why a file is on no track of the chosen edition. */
	function unused(entry: Entry): string {
		if (entry.file.size > MAX_TRACK_BYTES) return 'It is larger than 64 MiB, so it can’t be uploaded.';
		if (!entry.heard) return 'It couldn’t be read as complete FLAC audio, so it can’t be matched. Choose its track if you know it.';
		const here = entry.nominated.find((n) => n.release === edition);
		const holder = here && fileAt(atKey(here));
		if (here) return `Its audio is disc ${here.disc} track ${here.track} of this edition${holder ? `, which ${holder.name} fills` : ''}.`;
		const elsewhere = entry.nominated[0];
		if (!elsewhere) return 'No recorded original has this audio.';
		const other = identified?.releases.find((r) => r.release === elsewhere.release);
		return `Its audio is disc ${elsewhere.disc} track ${elsewhere.track} of ${other?.title ?? 'another edition'}.`;
	}

	const picked = (files: FileList | null): Picked[] => Array.from(files ?? [], (file) => ({ file, path: file.webkitRelativePath || file.name }));

	async function filesOf(item: FileSystemEntry): Promise<Picked[]> {
		if (item.isFile) {
			const file = await new Promise<File>((resolve, reject) => (item as FileSystemFileEntry).file(resolve, reject));
			return [{ file, path: item.fullPath.replace(/^\//, '') }];
		}
		if (!item.isDirectory) return [];
		const reader = (item as FileSystemDirectoryEntry).createReader();
		const found: Picked[] = [];
		for (;;) {
			const batch = await new Promise<FileSystemEntry[]>((resolve, reject) => reader.readEntries(resolve, reject));
			if (!batch.length) return found;
			for (const child of batch) found.push(...await filesOf(child));
		}
	}

	async function dropped(event: DragEvent) {
		event.preventDefault();
		over = false;
		if (request) return;
		const mine = ++selection;
		// Read before waiting, which empties the drop: an entry that can't be read leaves the plain files.
		const files = picked(event.dataTransfer?.files ?? null);
		const items = Array.from(event.dataTransfer?.items ?? []).map((item) => item.webkitGetAsEntry?.()).filter((item) => !!item);
		const found = items.length ? await Promise.all(items.map(filesOf)).then((listed) => listed.flat(), () => files) : files;
		if (mine !== selection) return;
		await identify(found);
	}

	function chosenFiles(event: Event & { currentTarget: HTMLInputElement }) {
		const files = picked(event.currentTarget.files);
		event.currentTarget.value = '';
		void identify(files);
	}

	async function identify(all: Picked[]) {
		if (request) return;
		selection++;
		error = progress = result = '';
		identified = undefined;
		edition = '';
		selected = undefined;
		chosen = rows = {};
		const flac = all.filter(({ path }) => /\.flac$/i.test(path))
			.sort((a, b) => a.path.localeCompare(b.path, undefined, { numeric: true }));
		if (!flac.length) return void (error = 'Choose or drop the FLAC files of one album, or its folder.');
		if (flac.length > MAX_FILES) return void (error = `Choose at most ${MAX_FILES} files at a time.`);
		skipped = all.length - flac.length;
		const started = await begin();
		if (!started) return;
		const [fence, attempt] = started;
		try {
			// One file at a time, so a large album never holds more than one file in memory.
			const reads: FlacFile[] = [];
			for (const [n, { file }] of flac.entries()) {
				if (attempt.signal.aborted) return;
				progress = `Reading the audio of file ${n + 1} of ${flac.length}…`;
				reads.push(file.size > MAX_TRACK_BYTES ? { comments: [] } : await readFlac(file).catch(() => ({ comments: null })));
			}
			if (attempt.signal.aborted) return;
			const heard = reads.flatMap((read, i) => read.audio ? [{ i, audio: read.audio }] : []);
			const asked = forRequest?.kind === 'release' ? [forRequest.mbid] : forRequest?.wanted.filter((choice) => !choice.published).map((choice) => choice.release_mbid) ?? [];
			const named = [...asked, ...reads.flatMap((read) => taggedReleases(read.comments))];
			const releases = [...new Set(named.filter((id) => id !== null))].slice(0, 8);
			progress = 'Matching each file’s audio to the recorded originals…';
			const found = heard.length || releases.length
				? await send(fence, attempt, (client) => identifyAlbum(client, heard.map((h) => h.audio), releases, attempt.signal))
				: { files: [], releases: [] };
			if (!found) return void (attempt.signal.aborted || clear());
			if (attempt.signal.aborted) return;
			entries = flac.map(({ file, path }, i) => ({
				file, name: path, comments: reads[i].comments, heard: !!reads[i].audio,
				nominated: found.files[heard.findIndex((h) => h.i === i)] ?? []
			}));
			identified = { files: entries.map((e) => e.nominated), releases: found.releases };
			const ranking = rankEditions(identified, forRequest?.kind === 'release' ? forRequest.mbid : undefined);
			if (ranking.chosen) choose(ranking.chosen, ranking.ambiguous ? 'request' : 'files');
			progress = '';
		} catch (cause) {
			if (attempt.signal.aborted) return;
			progress = '';
			const failure = identifyFailure(cause);
			if (failure.lost) clear(failure.message);
			else error = failure.message;
		} finally {
			if (request === attempt) request = undefined;
		}
	}

	/** The one confirmation: holds each track's file where its exact audio is the original, then publishes the album. */
	async function publish() {
		if (request || !release || blockers.length) return;
		selection++;
		error = result = '';
		publishing = true;
		const target = release;
		const started = await begin();
		if (!started) return;
		const [fence, attempt] = started;
		let held = 0;
		try {
			if (attempt.signal.aborted) return;
			for (const [n, track] of target.tracks.entries()) {
				const key = atKey(track);
				const entry = fileAt(key);
				const at = `${target.release}/${key}`;
				if (!entry) return;
				if (entry.heldAt === at) {
					held++;
					continue;
				}
				progress = `Checking and holding track ${n + 1} of ${target.tracks.length}…`;
				if (entry.file.size > MAX_TRACK_BYTES) {
					rows[key] = 'This track is too large to upload.';
					continue;
				}
				try {
					const done = await send(fence, attempt, (client) => uploadTrack(client, target.release, track, entry.file, attempt.signal));
					if (!done) return void (attempt.signal.aborted || clear());
					if (attempt.signal.aborted) return;
					entries = entries.map((e) => e === entry ? { ...e, heldAt: at } : e.heldAt === at ? { ...e, heldAt: undefined } : e);
					rows[key] = 'Its audio is the original. Held.';
					held++;
				} catch (cause) {
					if (attempt.signal.aborted) return;
					const failure = trackFailure(cause, !track.original ? 'no_reference' : !entry.heard ? 'fulfilment_invalid_flac'
						: entry.nominated.some((n) => n.release === target.release && atKey(n) === key) ? 'original' : 'not_the_reference');
					rows[key] = failure.message;
					if (failure.lost) return clear(failure.message);
				}
			}
			if (held < target.tracks.length) {
				progress = `${held} of ${target.tracks.length} tracks are held. Nothing was published. Fix the tracks marked below, then publish again; held tracks are kept.`;
				return;
			}
			progress = 'Publishing…';
			const published = await send(fence, attempt, (client) => completeAlbum(client, target.release, attempt.signal));
			if (!published) return void (attempt.signal.aborted || clear());
			if (attempt.signal.aborted) return;
			progress = '';
			const listed = [...published.fulfilled, ...published.open].some(({ id }) => id === forRequest?.id);
			const settled = forRequest && has(target, forRequest) && !listed ? ` “${forRequest.title}” was no longer open when the album was published.` : '';
			result = publishedMessage(published) + settled;
			onpublished?.();
		} catch (cause) {
			if (attempt.signal.aborted) return;
			const failure = completeFailure(cause);
			progress = '';
			if (failure.lost) clear(failure.message);
			else error = failure.message;
		} finally {
			if (request === attempt) {
				request = undefined;
				publishing = false;
			}
		}
	}

	const has = (target: ListedRelease, asked: AdminTrackRequest) =>
		asked.kind === 'release' ? target.release === asked.mbid : target.tracks.some((t) => t.recording === asked.mbid);
</script>

<svelte:window onpagehide={() => clear('')} onstorage={({ key }) => { if (key === LIBRARY_AUTH_TRANSITION_KEY) clear(); }} />
<section aria-labelledby="album-heading">
	<h2 class="nt-workbench-heading" id="album-heading" tabindex="-1" bind:this={heading}>Upload an album</h2>
	{#if forRequest}
		<p>For the request “{forRequest.title}”. <button type="button" class="nt-button nt-button--ghost"
			aria-disabled={publishing} onclick={() => publishing || ondismiss?.()}>Upload without a request</button></p>
		{#if forRequest.wanted.length}
			<p id="album-wanted">Members are waiting for:</p>
			<ul aria-labelledby="album-wanted">{#each forRequest.wanted as choice, i (i)}<li>{wantedLabel(choice)}</li>{/each}</ul>
		{/if}
	{/if}
	<p>Choose or drop every FLAC file of one album, or its folder. Tags aren’t needed: NNTune matches each file’s audio to the recorded originals and fills in the album’s details and artwork. Check what it found, correct it if needed, then publish once. A track is published only when its audio is exactly the original.</p>
	<div class="nt-panel drop" class:over role="group" aria-label="Album files"
		ondragover={(event) => { event.preventDefault(); over = true; }} ondragleave={() => (over = false)} ondrop={dropped}>
		<p><Icon name="upload" size={18} /> Drop the album’s files or folder here, or</p>
		<div class="nt-actions">
			<label class="nt-button">Choose files
				<input class="nt-visually-hidden" type="file" accept=".flac,audio/flac,audio/x-flac" multiple
					aria-disabled={!!request} onchange={chosenFiles} />
			</label>
			<label class="nt-button nt-button--ghost">Choose a folder
				<input class="nt-visually-hidden" type="file" webkitdirectory aria-disabled={!!request} onchange={chosenFiles} />
			</label>
		</div>
	</div>
	<div role="status">{status}</div>
	{#if error}<p role="alert">{error}</p>{/if}
	{#if identified}
		{#if ranked.length}
			<fieldset>
				<legend>Edition</legend>
				{#each ranked as { release: option, matched } (option.release)}
					{@const wanted = forRequest ? wantedOn(option.release, forRequest) : ''}
					<label class="edition">
						<input type="radio" name="album-edition" value={option.release} checked={edition === option.release}
							onchange={() => choose(option.release)} disabled={!!request} />
						<img src={artUrl('release', option.release, 250)} alt="" width="56" height="56" loading="lazy" />
						<span><strong>{option.title}</strong><br />{[option.artist, option.year].filter(Boolean).join(' · ')}
							· {matched} of {option.tracks.length} tracks found{#if wanted}<br />Still wanted: {wanted}{/if}</span>
					</label>
				{/each}
			</fieldset>
		{/if}
		{#if release}
			{#if forRequest && !result}<p>{requestNote(release, forRequest)}</p>{/if}
			<!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users need to scroll the table.) -->
			<div class="nt-table-wrap" tabindex="0" role="region" aria-label={`Tracks of ${release.title}`}>
				<table class="nt-table">
					<thead><tr><th scope="col">Track</th><th scope="col">Title</th><th scope="col">File</th><th scope="col">Check</th></tr></thead>
					<tbody>
						{#each release.tracks as track (atKey(track))}
							{@const key = atKey(track)}
							{@const entry = fileAt(key)}
							<tr>
								<td class="nt-num">{track.disc}-{track.track}</td>
								<th scope="row">{track.title}</th>
								<td>
									<select aria-label={`File for ${label(track)}`} bind:value={chosen[key]} disabled={!!request}
										onchange={() => { rows[key] = ''; progress = result = ''; }}>
										<option value="">No file</option>
										{#each entries as { name }, i (i)}<option value={String(i)}>{name}</option>{/each}
									</select>
								</td>
								<td>{rows[key] || (!track.original ? 'No original recorded'
									: !entry ? 'Missing'
									: entry.nominated.some((n) => n.release === edition && atKey(n) === key) ? 'Audio matches the original'
									: 'Chosen by you; checked on publish')}{#if doubts[key]}<br /><strong>{doubts[key]}</strong>{/if}</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
			{#if entries.some((_, i) => !used.has(String(i)))}
				<ul class="nt-rows" role="list" aria-label="Files not used">
					{#each entries.filter((_, i) => !used.has(String(i))) as entry, i (i)}
						<li class="nt-row"><bdi>{entry.name}</bdi> · not used. {unused(entry)}{titled(entry)}</li>
					{/each}
				</ul>
			{/if}
			{#if Object.keys(doubts).length}
				<p>{Object.keys(doubts).length === 1 ? 'One file’s tags' : `${Object.keys(doubts).length} files’ tags`} disagree with this
					edition, can’t be read or can’t be checked, as marked above. NNTune places and proves each file by its audio alone and
					never publishes its tags, but they can mean you have another edition. Choose another edition or file, or confirm this one.</p>
				<label><input type="checkbox" checked={!unconfirmed} disabled={!!request}
					onchange={(event) => (confirmed = event.currentTarget.checked ? { ...doubts } : {})} /> This is the edition I have</label>
			{/if}
			{#if blockers.length}
				<ul aria-label="Before publishing">{#each blockers as blocker (blocker)}<li>{blocker}</li>{/each}</ul>
			{/if}
			<div class="nt-actions">
				<button type="button" class="nt-button" aria-disabled={!!request || !!blockers.length} onclick={publish}>Publish album</button>
			</div>
		{:else if !ranked.some(({ matched }) => matched)}
			<ul class="nt-rows" role="list" aria-label="Files not matched">
				{#each entries as entry, i (i)}<li class="nt-row"><bdi>{entry.name}</bdi> · {unused(entry)}</li>{/each}
			</ul>
		{/if}
	{/if}
</section>

<style>
	.drop { display: grid; gap: var(--nt-space-px-8); max-inline-size: 40rem; border: 2px dashed var(--nt-border, currentColor); }
	.drop.over { border-style: solid; }
	.drop p { margin: 0; display: flex; align-items: center; gap: var(--nt-space-px-8); }
	fieldset { display: grid; gap: var(--nt-space-px-8); margin-block: var(--nt-space-px-12); border: 0; padding: 0; }
	legend { padding: 0; font-weight: var(--nt-weight-strong); }
	.edition { display: flex; align-items: center; gap: var(--nt-space-px-12); }
	.edition img { border-radius: var(--nt-radius-sm, 4px); object-fit: cover; }
	label.nt-button { cursor: pointer; }
	button[aria-disabled='true'] { opacity: 0.65; cursor: not-allowed; }
	.nt-row { overflow-wrap: anywhere; }
	/* A long check must not squeeze the titles and file names it is about. */
	tbody th { overflow-wrap: break-word; }
	td:has(select) { min-inline-size: 16rem; }
</style>
