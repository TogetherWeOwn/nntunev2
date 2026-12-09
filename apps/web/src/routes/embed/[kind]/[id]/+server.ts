import { embedDocument, embedPolicy } from '#lib/share-pages/embed-html.js';
import { loadShare } from '#lib/share-pages/load.js';
import { shareCard } from '#lib/share-pages/meta.js';
import { shareUrl } from '#lib/share/target.js';
import type { RequestHandler } from './$types';

export const GET: RequestHandler = async (event) => {
	const { kind, id, origin, share } = await loadShare(event);
	const nonce = crypto.randomUUID();
	return new Response(embedDocument(shareCard(kind, share), shareUrl(origin, { kind, id }), nonce), {
		headers: {
			'content-type': 'text/html; charset=utf-8',
			'content-security-policy': embedPolicy(nonce),
			'cache-control': 'public, max-age=300'
		}
	});
};
