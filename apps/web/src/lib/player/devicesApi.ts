// Only imported with `import()` (or as a type): Connect must stay out of the first-load chunks.
import { ApiError, type ApiClient } from '../api/client.js';

export type DeviceKind = 'desktop' | 'phone' | 'tablet';
/** What one player is doing; `volume` is 0 to 100. */
export type DeviceState = { track_id: string | null; position_ms: number; paused: boolean; volume: number };
export type MemberDevice = {
	device_id: string; label: string; kind: DeviceKind; is_self: boolean; seen_ago_ms: number;
	/** `state_ago_ms` is the age of the report, which `position_ms` was true at. */
	state: (DeviceState & { state_ago_ms: number }) | null;
};
export type DeviceCommand =
	| { kind: 'play' } | { kind: 'pause' } | { kind: 'next' } | { kind: 'previous' }
	| { kind: 'volume'; args: { level: number } }
	| { kind: 'transfer'; args: { track_id: string; position_ms: number; paused: boolean; queue: string[] } };
export type DeviceSync = { devices: MemberDevice[]; commands: (DeviceCommand & { id: number })[]; poll_hint_ms: number };

const DEVICES = '/v1/me/devices';
const DEVICE_KINDS: readonly unknown[] = ['desktop', 'phone', 'tablet'];
const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === 'object' && value !== null && !Array.isArray(value);
const isAmount = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value) && value >= 0;

function parseDeviceState(value: unknown): MemberDevice['state'] {
	if (!isRecord(value)) return null;
	const { track_id, position_ms, paused, volume, state_ago_ms } = value;
	if ((track_id !== null && typeof track_id !== 'string') || !isAmount(position_ms) || typeof paused !== 'boolean' ||
		!isAmount(volume) || !isAmount(state_ago_ms)) return null;
	return { track_id, position_ms, paused, volume: Math.min(100, volume), state_ago_ms };
}

function parseDeviceCommand(value: unknown): DeviceSync['commands'][number] | null {
	if (!isRecord(value) || !Number.isSafeInteger(value.id)) return null;
	const { kind, args } = value, id = value.id as number;
	if (kind === 'play' || kind === 'pause' || kind === 'next' || kind === 'previous') return { id, kind };
	if (!isRecord(args)) return null;
	if (kind === 'volume') return isAmount(args.level) ? { id, kind, args: { level: Math.min(100, args.level) } } : null;
	if (kind === 'transfer' && typeof args.track_id === 'string' && isAmount(args.position_ms) && Array.isArray(args.queue)) {
		return { id, kind, args: { track_id: args.track_id, position_ms: args.position_ms, paused: args.paused === true,
			queue: args.queue.filter((track): track is string => typeof track === 'string') } };
	}
	return null;
}

/** Rows or commands this app cannot read are dropped, so a newer server never breaks the player. */
function parseDeviceSync(value: unknown): DeviceSync {
	if (!isRecord(value) || !Array.isArray(value.devices) || !Array.isArray(value.commands) || !isAmount(value.poll_hint_ms)) {
		throw new ApiError(502, 'request_failed', 'Invalid devices response');
	}
	const devices = value.devices.flatMap((row): MemberDevice[] => {
		if (!isRecord(row) || typeof row.device_id !== 'string' || typeof row.label !== 'string' ||
			!DEVICE_KINDS.includes(row.kind) || !isAmount(row.seen_ago_ms)) return [];
		return [{ device_id: row.device_id, label: row.label, kind: row.kind as DeviceKind, is_self: row.is_self === true,
			state: parseDeviceState(row.state), seen_ago_ms: row.seen_ago_ms }];
	});
	const commands = value.commands.flatMap((row) => parseDeviceCommand(row) ?? []);
	return { devices, commands, poll_hint_ms: value.poll_hint_ms };
}

export function createDevicesApi(client: ApiClient) {
	return {
		/** Reports this player and returns the member's other live players plus any commands waiting for it. */
		async syncDevices(body: { device_id: string; label: string; kind: DeviceKind; state?: DeviceState }, signal?: AbortSignal): Promise<DeviceSync> {
			return parseDeviceSync(await client.post<unknown>(`${DEVICES}/sync`, body, signal));
		},
		/** Queues a command for one of the member's other players. 404 means that player is gone. */
		async sendDeviceCommand(deviceId: string, command: DeviceCommand): Promise<void> {
			const { kind, ...rest } = command;
			await client.post<unknown>(`${DEVICES}/${encodeURIComponent(deviceId)}/commands`, { kind, args: 'args' in rest ? rest.args : {} });
		},
		/** Best effort when the page closes; `keepalive` lets the request outlive it. */
		async forgetDevice(deviceId: string): Promise<void> {
			await client.delete<unknown>(`${DEVICES}/${encodeURIComponent(deviceId)}`, undefined, undefined, true);
		}
	};
}

export type DevicesApi = ReturnType<typeof createDevicesApi>;
