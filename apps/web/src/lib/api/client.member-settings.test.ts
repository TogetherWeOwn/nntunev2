import { describe, expect, it, vi } from 'vitest';
import { ApiClient, DEFAULT_MEMBER_SETTINGS } from './client.js';

const json = (body: unknown) => Response.json(body);

describe('member settings and account data client', () => {
	it('fills in what an older API does not send, and sends only the changed fields', async () => {
		const fetchFn = vi.fn(async () => json({ show_unavailable: false, mono_audio: true, country: 'NZ' }));
		const client = new ApiClient({ baseUrl: 'https://api.example.test', fetchFn });
		expect(await client.getMemberSettings()).toEqual({ ...DEFAULT_MEMBER_SETTINGS, show_unavailable: false, mono_audio: true, country: 'NZ' });
		await client.putMemberSettings({ country: null, birthday: '1990-02-03' });
		expect(fetchFn).toHaveBeenLastCalledWith('https://api.example.test/v1/me/settings', expect.objectContaining({ method: 'PUT', body: '{"country":null,"birthday":"1990-02-03"}' }));
	});

	it('reads, sets and clears taste exclusions', async () => {
		const fetchFn = vi.fn()
			.mockResolvedValueOnce(json({ items: [{ kind: 'playlist', target_id: 'p1', created_at: 5 }] }))
			.mockResolvedValueOnce(json({ kind: 'track', target_id: 't1', created_at: 6 }))
			.mockResolvedValueOnce(json({ cleared: true }));
		const client = new ApiClient({ baseUrl: 'https://api.example.test', fetchFn });
		expect(await client.getTasteExclusions()).toEqual({ items: [{ kind: 'playlist', target_id: 'p1', created_at: 5 }] });
		await client.setTasteExclusion('track', 't1', true);
		expect(fetchFn).toHaveBeenLastCalledWith('https://api.example.test/v1/me/taste-exclusions', expect.objectContaining({ method: 'PUT', body: '{"kind":"track","target_id":"t1"}' }));
		await client.setTasteExclusion('track', 't1', false);
		expect(fetchFn).toHaveBeenLastCalledWith('https://api.example.test/v1/me/taste-exclusions', expect.objectContaining({ method: 'DELETE', body: '{"kind":"track","target_id":"t1"}' }));
	});

	it('returns the export zip with the server filename, or a default', async () => {
		const zip = (disposition?: string) => new Response('PK', { headers: { 'content-type': 'application/zip', ...(disposition && { 'content-disposition': disposition }) } });
		const fetchFn = vi.fn().mockResolvedValueOnce(zip('attachment; filename="nntune-export-2026.zip"')).mockResolvedValueOnce(zip());
		const client = new ApiClient({ baseUrl: 'https://api.example.test', fetchFn });
		const first = await client.exportMyData();
		expect(first.filename).toBe('nntune-export-2026.zip');
		expect(await first.blob.text()).toBe('PK');
		expect(fetchFn).toHaveBeenCalledWith('https://api.example.test/v1/me/export', expect.objectContaining({ method: 'POST' }));
		expect((await client.exportMyData()).filename).toBe('nntune-export.zip');
	});
});
