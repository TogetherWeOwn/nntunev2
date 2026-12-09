import { isShareTimestamp } from '../player/shareTimestamp.js';

export type ShareKind = 'track' | 'album' | 'artist' | 'playlist';

export type ShareTarget = {
	kind: ShareKind;
	id: string;
	title: string;
	subtitle?: string;
	artUrl?: string;
};

const KINDS: readonly ShareKind[] = ['track', 'album', 'artist', 'playlist'];

export function parseShareKind(v: string): ShareKind | null {
	return KINDS.find((kind) => kind === v) ?? null;
}

export function shareUrl(origin: string, t: Pick<ShareTarget, 'kind' | 'id'>, startAtSeconds?: number): string {
	const base = `${origin}/s/${t.kind}/${encodeURIComponent(t.id)}`;
	if (t.kind !== 'track' || startAtSeconds === undefined || !isShareTimestamp(startAtSeconds)) return base;
	return `${base}?t=${Math.floor(startAtSeconds)}`;
}

export function embedUrl(origin: string, kind: ShareKind, id: string): string {
	return `${origin}/embed/${kind}/${encodeURIComponent(id)}`;
}

export type EmbedSize = { id: string; label: string; width: number; height: number };

export function embedSizes(kind: ShareKind): EmbedSize[] {
	return kind === 'track'
		? [
				{ id: 'compact', label: 'Compact', width: 352, height: 152 },
				{ id: 'large', label: 'Large', width: 352, height: 352 }
			]
		: [{ id: 'standard', label: 'Standard', width: 352, height: 420 }];
}

function escapeAttribute(value: string): string {
	return value.replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

export function embedCode(origin: string, t: ShareTarget, size: { width: number; height: number } = embedSizes(t.kind)[0]!): string {
	const attributes = [
		`src="${escapeAttribute(embedUrl(origin, t.kind, t.id))}"`,
		`title="${escapeAttribute(`${t.title} on NNTune`)}"`,
		`width="${size.width}"`,
		`height="${size.height}"`,
		'style="border:0;border-radius:12px"',
		'loading="lazy"'
	];
	return `<iframe ${attributes.join(' ')}></iframe>`;
}

export function socialLinks(url: string, text: string): { name: string; href: string }[] {
	const u = encodeURIComponent(url);
	const t = encodeURIComponent(text);
	const both = encodeURIComponent(`${text} ${url}`);
	return [
		{ name: 'X', href: `https://twitter.com/intent/tweet?text=${t}&url=${u}` },
		{ name: 'Facebook', href: `https://www.facebook.com/sharer/sharer.php?u=${u}` },
		{ name: 'WhatsApp', href: `https://wa.me/?text=${both}` },
		{ name: 'Telegram', href: `https://t.me/share/url?url=${u}&text=${t}` },
		{ name: 'Reddit', href: `https://www.reddit.com/submit?url=${u}&title=${t}` },
		{ name: 'Email', href: `mailto:?subject=${t}&body=${both}` }
	];
}

export function formatClock(seconds: number): string {
	const whole = Math.max(0, Math.floor(seconds));
	const hours = Math.floor(whole / 3600);
	const minutes = Math.floor((whole % 3600) / 60);
	const rest = String(whole % 60).padStart(2, '0');
	return hours > 0 ? `${hours}:${String(minutes).padStart(2, '0')}:${rest}` : `${minutes}:${rest}`;
}
