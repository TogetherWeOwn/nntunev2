import { loadShare } from '#lib/share-pages/load.js';
import { realPage, shareCard, shareMeta } from '#lib/share-pages/meta.js';
import type { PageServerLoad } from './$types';

export const load: PageServerLoad = async (event) => {
	const { kind, id, origin, share } = await loadShare(event);
	const card = shareCard(kind, share);
	return { kind, id, mbid: share?.mbid ?? null, title: share?.title ?? null, card, meta: shareMeta(origin, kind, id, card), open: realPage(kind, id, event.url.searchParams.get('t')) };
};
