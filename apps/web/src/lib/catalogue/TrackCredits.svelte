<script lang="ts" module>
	import { mount, unmount } from 'svelte';
	import Self from './TrackCredits.svelte';
	import type { CatalogueCredit, ReleaseInfo, TrackCredits as CreditsData } from './client.js';

	let showing = false;

	/** Mounts the dialog on `document.body`, like Share: the shell rail is hidden on phones. */
	export function mountCredits(mbid: string) {
		if (showing) return;
		showing = true;
		const dialog = mount(Self, {
			target: document.body,
			props: { mbid, onclose: () => { showing = false; void unmount(dialog); } }
		});
	}

	/** MusicBrainz dates keep their precision, so "1997" stays a year and "1973-03" a month. */
	export function formatPartialDate(date: string | null | undefined): string | null {
		const [year, month, day] = (date ?? '').split('-').map(Number);
		if (!year) return null;
		if (!month) return String(year);
		const when = new Date(Date.UTC(year, month - 1, day ?? 1));
		return when.toLocaleDateString('en-US', { timeZone: 'UTC', year: 'numeric', month: 'long', ...(day && { day: 'numeric' }) });
	}

	const SPECIAL_COUNTRIES: Record<string, string> = { XW: 'Worldwide', XE: 'Europe' };

	export function countryName(code: string | null | undefined): string | null {
		if (!code) return null;
		const upper = code.toUpperCase();
		if (SPECIAL_COUNTRIES[upper]) return SPECIAL_COUNTRIES[upper];
		try {
			return new Intl.DisplayNames('en', { type: 'region' }).of(upper) ?? upper;
		} catch {
			return upper;
		}
	}

	export type CreditPersonLine = { mbid: string; name: string; note: string | null };
	export type CreditGroup = { title: string; people: CreditPersonLine[] };

	const ROLE_NOTE: Record<string, string> = {
		composer: 'Composer', lyricist: 'Lyricist', writer: 'Writer', remixer: 'Remixer', arranger: 'Arranger', conductor: 'Conductor',
		engineer: 'Engineer', mix: 'Mixing', mastering: 'Mastering', vocal: 'Vocals', producer: 'Producer', performer: 'Performer'
	};
	const GROUP_OF: Record<string, string> = {
		composer: 'Written by', lyricist: 'Written by', writer: 'Written by',
		producer: 'Produced by',
		performer: 'Performers', vocal: 'Performers', instrument: 'Performers',
		engineer: 'Engineering', mix: 'Engineering', mastering: 'Engineering'
	};
	const ORDER = ['Performers', 'Written by', 'Produced by', 'Engineering', 'Also credited'];
	const sentence = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

	/**
	 * The relationship credits, grouped the way a listener reads them. One person appears once per group,
	 * with their roles joined ("Composer, Lyricist"); a work's writers count as writers of the song.
	 */
	export function creditGroups(credits: CreditsData | null): CreditGroup[] {
		const groups = new Map<string, Map<string, { name: string; notes: string[] }>>();
		const add = (role: string, artist: { mbid: string; name: string }, detail: string | null) => {
			const title = GROUP_OF[role] ?? 'Also credited';
			const people = groups.get(title) ?? groups.set(title, new Map()).get(title)!;
			const person = people.get(artist.mbid) ?? people.set(artist.mbid, { name: artist.name, notes: [] }).get(artist.mbid)!;
			const note = detail ? sentence(detail) : (ROLE_NOTE[role] ?? sentence(role));
			if (!person.notes.includes(note)) person.notes.push(note);
		};
		for (const work of credits?.works ?? []) for (const writer of work.writers) add(writer.role, writer.artist, null);
		for (const { role, people } of credits?.roles ?? []) for (const person of people) add(role, person.artist, person.detail);
		return ORDER.flatMap((title) => {
			const people = groups.get(title);
			if (!people) return [];
			const lines = [...people].map(([mbid, { name, notes }]) => ({ mbid, name, note: title === 'Produced by' && notes.join() === 'Producer' ? null : notes.join(', ') }));
			return [{ title, people: lines }];
		});
	}

	export type ReleaseFacts = {
		date: string | null; country: string | null; labels: { name: string; catalogueNumber: string | null }[]; phonographic: string | null;
	};

	/** The album footer's lines. MusicBrainz holds no copyright text, so the ℗ line is made from the date and label. */
	export function releaseFacts(info: ReleaseInfo | null): ReleaseFacts | null {
		const release = info?.release;
		const date = formatPartialDate(release?.date ?? info?.release_group.first_release_date);
		const country = countryName(release?.country);
		const labels = (release?.labels ?? []).map((label) => ({ name: label.name, catalogueNumber: label.catalogue_number }));
		const year = (release?.date ?? info?.release_group.first_release_date)?.slice(0, 4);
		const phonographic = year && labels[0] ? `℗ ${year} ${labels[0].name}` : null;
		return date || country || labels.length ? { date, country, labels, phonographic } : null;
	}

	/** "A feat. B": every credited artist with the join phrase MusicBrainz keeps after each name. */
	export const creditText = (artists: readonly CatalogueCredit[] | undefined, fallback: string | null) =>
		artists?.length ? artists.map((a) => a.name + a.join_phrase).join('') : fallback;
</script>

<script lang="ts">
	/**
	 * Credits, in three places that share one lazily loaded chunk: the dialog (`onclose`), the song page's
	 * section (a recording `mbid`), and an album's footer (`footer`, with a release `mbid`).
	 */
	import { onDestroy, onMount, untrack } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError } from '../api/client.js';
	import { observeAccountSession } from '../auth-fence.js';
	import Icon from '../design/Icon.svelte';
	import { readReleaseInfo, readTrack, readTrackCredits, type CatalogueTrack } from './client.js';

	let { mbid, onclose, footer = false }: { mbid: string; onclose?: () => void; footer?: boolean } = $props();
	let dialog = $state<HTMLDialogElement>();
	onMount(() => dialog?.showModal());
	type View =
		| { kind: 'loading' | 'signin' | 'error' }
		| { kind: 'ready'; track: CatalogueTrack | null; credits: CreditsData | null; info: ReleaseInfo | null };
	let view = $state.raw<View>({ kind: 'loading' });
	let abort: AbortController | undefined;
	const account = observeAccountSession(() => { abort?.abort(); view = { kind: 'signin' }; });
	onDestroy(() => { abort?.abort(); account.dispose(); });

	$effect(() => {
		const id = mbid;
		untrack(() => void load(id));
	});

	async function load(id: string) {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		view = { kind: 'loading' };
		try {
			const owner = await account.capture();
			if (!owner) return void (view = { kind: 'error' });
			const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
			if (footer) {
				const info = await readReleaseInfo(client, id, signal);
				if (!signal.aborted) view = { kind: 'ready', track: null, credits: null, info };
				return;
			}
			const [track, credits] = await Promise.all([readTrack(client, id, signal), readTrackCredits(client, id, signal)]);
			const info = track?.release_mbid ? await readReleaseInfo(client, track.release_mbid, signal) : null;
			if (signal.aborted) return;
			view = { kind: 'ready', track, credits, info };
		} catch (cause) {
			if (signal.aborted) return;
			view = { kind: cause instanceof ApiError && cause.status === 401 ? 'signin' : 'error' };
		}
	}

	const groups = $derived(view.kind === 'ready' ? creditGroups(view.credits) : []);
	const facts = $derived(view.kind === 'ready' ? releaseFacts(view.info) : null);
</script>

{#snippet content()}
<div class="credits" aria-busy={view.kind === 'loading'}>
	{#if view.kind === 'ready'}
		{@const { track } = view}
		{#if track?.artists?.length || track?.artist}
			<section aria-label="Performed by">
				<h3>Performed by</h3>
				<p class="who">
					{#if track.artists?.length}
						{#each track.artists as artist (artist.mbid + artist.join_phrase)}<a href={`/artist/${artist.mbid}`}>{artist.name}</a>{artist.join_phrase}{/each}
					{:else if track.artist_mbid}<a href={`/artist/${track.artist_mbid}`}>{track.artist}</a>
					{:else}{track.artist}{/if}
				</p>
			</section>
		{/if}
		{#each groups as group (group.title)}
			<section aria-label={group.title}>
				<h3>{group.title}</h3>
				<ul>
					{#each group.people as person (person.mbid)}
						<li><a href={`/artist/${person.mbid}`}>{person.name}</a>{#if person.note}<span class="note">{person.note}</span>{/if}</li>
					{/each}
				</ul>
			</section>
		{/each}
		{#if track?.release || facts}
			<section aria-label="Source">
				<h3>Source</h3>
				{#if track?.release}<p class="who">{#if track.release_mbid}<a href={`/album/${track.release_mbid}`}>{track.release}</a>{:else}{track.release}{/if}</p>{/if}
				{#if facts}
					<p class="muted">{[facts.labels.map((l) => l.name).join(', ') || null, facts.date, facts.country].filter(Boolean).join(' · ')}</p>
				{/if}
			</section>
		{/if}
		{#if !groups.length}
			<p class="muted">We don’t have writer, producer or musician credits for this song yet.</p>
		{/if}
	{:else if view.kind === 'loading'}
		<p class="muted" role="status">Loading credits…</p>
	{:else if view.kind === 'signin'}
		<p class="muted">Sign in to see credits.</p>
	{:else}
		<p class="muted" role="alert">Credits didn’t load. Close this and try again.</p>
	{/if}
</div>
{/snippet}

{#if footer}
	{#if facts}
		<footer class="footer" aria-label="Release details">
			{#if facts.date}<p class="date">{facts.date}</p>{/if}
			{#if facts.country}<p>Released in {facts.country}</p>{/if}
			{#each facts.labels as label (label.name + label.catalogueNumber)}
				<p>{label.name}{#if label.catalogueNumber}<span class="catno">Cat. no. {label.catalogueNumber}</span>{/if}</p>
			{/each}
			{#if facts.phonographic}<p>{facts.phonographic}</p>{/if}
		</footer>
	{/if}
{:else}
{#if onclose}
	<dialog bind:this={dialog} aria-label={view.kind === 'ready' && view.track ? `Credits for ${view.track.title}` : 'Credits'} {onclose}
		onclick={(event) => { if (event.target === dialog) dialog?.close(); }}>
		<div class="body">
			<header>
				<div class="heading">
					<h1>{view.kind === 'ready' && view.track ? view.track.title : 'Credits'}</h1>
					{#if view.kind === 'ready' && view.track}<p>{creditText(view.track.artists, view.track.artist) ?? ''}</p>{/if}
				</div>
				<form method="dialog"><button type="submit" class="icon" aria-label="Close"><Icon name="x" size={20} /></button></form>
			</header>
			{@render content()}
		</div>
	</dialog>
{:else}
	{@render content()}
{/if}
{/if}

<style>
	.credits { display: grid; gap: var(--nt-space-px-16); }
	section { display: grid; gap: var(--nt-space-px-4); }
	h3 { margin: 0; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); color: var(--nt-fg-muted); }
	ul { display: grid; gap: var(--nt-space-px-4); margin: 0; padding: 0; list-style: none; }
	p { margin: 0; }
	.who, li { font-size: var(--nt-text-base); overflow-wrap: anywhere; }
	.muted, .note { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.note::before { content: ' · '; }
	a { color: var(--nt-fg); text-decoration: none; }
	a:hover { text-decoration: underline; }

	dialog { inline-size: min(28rem, calc(100vw - 2rem)); max-block-size: min(90dvh, 40rem); padding: 0; border: 0; border-radius: var(--nt-radius-dialog); background: var(--nt-bg-raised); color: var(--nt-fg); box-shadow: var(--nt-shadow); overflow: auto; }
	dialog:modal { overscroll-behavior: contain; }
	dialog::backdrop { background: var(--nt-scrim); overscroll-behavior: contain; }
	.body { display: grid; gap: var(--nt-space-px-24); padding: var(--nt-space-px-24); }
	header { display: flex; align-items: start; gap: var(--nt-space-px-12); }
	.heading { flex: 1; min-inline-size: 0; }
	h1 { margin: 0; font-size: var(--nt-text-xl); line-height: var(--nt-leading-sm); overflow-wrap: anywhere; }
	.heading p { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); overflow-wrap: anywhere; }
	.icon { display: grid; place-items: center; inline-size: 2.25rem; block-size: 2.25rem; padding: 0; border: 0; border-radius: 50%; background: transparent; color: var(--nt-fg-muted); cursor: pointer; }
	.icon:hover { background: var(--nt-surface-tint); color: var(--nt-fg); }
	.footer { display: grid; gap: var(--nt-space-px-4); padding-block: var(--nt-space-px-24); color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	p { margin: 0; }
	.date { color: var(--nt-fg); }
	.catno::before { content: ' · '; }
</style>
