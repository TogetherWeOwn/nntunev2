import tokens from '#lib/design/tokens.css?raw';
import embed from './embed.css?raw';
import type { ShareCard } from './meta.js';

const ESCAPES: Record<string, string> = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
const escape = (value: string) => value.replace(/[&<>"']/g, (char) => ESCAPES[char] ?? char);

const MARK = '<svg viewBox="0 0 24 24" width="40" height="40" aria-hidden="true"><path d="M5 9v6M9 5v14M13 8v8M17 6v12M21 10v4" stroke="currentColor" stroke-width="2" stroke-linecap="round" fill="none"/></svg>';

/** The framable card as one static document: no script, and a style element only its own nonce can run. */
export function embedDocument(card: ShareCard, listenUrl: string, nonce: string): string {
	const cover = card.art ? `<img src="${escape(card.art)}" alt="" width="500" height="500">` : `<span class="placeholder">${MARK}</span>`;
	return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="robots" content="noindex"><title>${escape(card.title)} — NNTune</title><style nonce="${nonce}">${tokens}${embed}</style></head><body><main><article>${cover}<div class="text"><h1>${escape(card.title)}</h1><p>${escape(card.line)}</p></div><footer><span class="wordmark">NNTune</span><a href="${escape(listenUrl)}" target="_blank" rel="noopener">Listen on NNTune</a></footer></article></main></body></html>`;
}

export const embedPolicy = (nonce: string) =>
	`default-src 'none'; style-src 'nonce-${nonce}'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors *`;
