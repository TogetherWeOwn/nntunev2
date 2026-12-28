import { expect, it, onTestFinished, vi } from 'vitest';
import { ApiClient } from '../api/client.js';
import { formatDuration } from '../format.js';
import { createDeviceConnect } from './connect.svelte.js';
import { createDevicesApi } from './devicesApi.js';
import { setup } from './fixtures/browserPlayback.js';

async function listeningBarTime(duration_ms: number) {
	vi.useFakeTimers();
	vi.stubGlobal('window', new EventTarget());
	vi.stubGlobal('document', Object.assign(new EventTarget(), {
		visibilityState: 'visible', baseURI: 'https://nntune.test/', location: { origin: 'https://nntune.test' }
	}));
	onTestFinished(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

	const { player } = setup();
	const mbid = '11111111-1111-4111-8111-111111111111';
	const track_id = '22222222-2222-4222-8222-222222222222';
	const fetchFn: typeof fetch = async (path) => {
		if (path === '/v1/me/devices/sync') return Response.json({
			devices: [{
				device_id: 'phone', label: 'Safari on iPhone', kind: 'phone', is_self: false, seen_ago_ms: 1000,
				state: { track_id: `${mbid}_${track_id}`, paused: false, position_ms: 10_000, state_ago_ms: 1000, volume: 70 }
			}],
			commands: [], poll_hint_ms: 2000
		});
		if (path === `/v1/tracks/${mbid}`) return Response.json({ mbid, track_id, title: 'Song', available: true, duration_ms });
		return new Response(null, { status: 404 });
	};
	const connect = createDeviceConnect(player, ({ owner, binding }) => {
		const client = new ApiClient({ baseUrl: '', fetchFn, session: { owner, binding } });
		return { ...createDevicesApi(client), get: client.get.bind(client) };
	});
	onTestFinished(connect.start(player.device!));
	await vi.advanceTimersByTimeAsync(1000);

	const remote = connect.remote!;
	const track = await connect.track(remote.state!.track_id!);
	const position = connect.position(remote, performance.now(), track!.duration_ms ?? undefined);
	return formatDuration(position / 1000);
}

it('the remote listening bar stops at the end of a one-second track', async () => {
	expect(await listeningBarTime(1000)).toBe('0:01');
});

it('the remote listening bar shows 0:00 when the catalogue duration is zero', async () => {
	expect(await listeningBarTime(0)).toBe('0:00');
});
