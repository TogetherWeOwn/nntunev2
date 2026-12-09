import type { CatalogueCredit, ReleaseInfo, TrackCredits } from './client.js';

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
export function creditGroups(credits: TrackCredits | null): CreditGroup[] {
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
