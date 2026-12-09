import type { Page } from '@playwright/test';

type Seed = { kind: string; id: string; title: string; subtitle: string; artPath: string | null; savedAt: number; pinnedAt?: number; trackIds?: string[] };
type Row = { kind: string; id: string; title: string; subtitle: string; art_path: string | null; saved_at: number; pinned_at: number | null; track_ids?: string[] };

const row = (item: Seed): Row => ({
	kind: item.kind, id: item.id, title: item.title, subtitle: item.subtitle, art_path: item.artPath, saved_at: item.savedAt,
	pinned_at: item.pinnedAt ?? null, ...(item.trackIds && { track_ids: item.trackIds })
});

/** The member's saved library on the account (`/v1/me/library`), kept in memory for one page. Pass what the page also holds locally. */
export async function installAccountLibrary(page: Page, seed: readonly object[] = []): Promise<void> {
	const rows = new Map((seed as readonly Seed[]).map((item) => [`${item.kind}:${item.id}`, row(item)]));
	const list = () => [...rows.values()].sort((a, b) => b.saved_at - a.saved_at);
	await page.route((url) => url.pathname === '/v1/me/library' || url.pathname.startsWith('/v1/me/library/'), async (route) => {
		const request = route.request();
		const [, , , , kind = '', id = '', pin] = new URL(request.url()).pathname.split('/');
		const key = `${kind}:${id}`;
		const body = request.postDataJSON() as Record<string, unknown> | null;
		const held = rows.get(key);
		if (request.method() === 'GET') return route.fulfill({ json: { items: list() } });
		if (id === '' && request.method() === 'POST') {
			for (const item of (body?.['items'] as Row[] | undefined) ?? []) {
				if (!rows.has(`${item.kind}:${item.id}`)) rows.set(`${item.kind}:${item.id}`, { ...item, pinned_at: null });
			}
			return route.fulfill({ json: { items: list() } });
		}
		if (request.method() === 'DELETE') {
			rows.delete(key);
			return route.fulfill({ json: {} });
		}
		if (pin) {
			if (!held) return route.fulfill({ status: 404, json: { code: 'not_found', message: 'Not saved', retryable: false } });
			held.pinned_at = body?.['pinned'] ? Date.now() : null;
			return route.fulfill({ json: held });
		}
		const next = { ...(body as Partial<Row>), kind, id, saved_at: held?.saved_at ?? Date.now(), pinned_at: held?.pinned_at ?? null } as Row;
		rows.set(key, next);
		return route.fulfill({ json: next });
	});
}
