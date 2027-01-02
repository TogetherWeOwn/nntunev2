import { ApiError, type ApiClient } from '../api/client.js';
import type { DeviceTrackId } from '../catalogue/ids.js';

export type DeviceKind = 'desktop' | 'phone' | 'tablet';
export type DeviceState = { track_id: DeviceTrackId | null; position_ms: number; paused: boolean; volume: number };
export type MemberDevice = {
	device_id: string; label: string; kind: DeviceKind; is_self: boolean; seen_ago_ms: number;
	state: (DeviceState & { state_ago_ms: number }) | null;
	/** Names the device's stored queue; null when it has none, absent from an API that stores none. */
	queue_rev?: string | null;
};
export type DeviceQueue = { rev: string; ids: DeviceTrackId[] };
/** What the start route takes from a page whose device syncs fail. */
export type UnsyncedDevice = { label: string; kind: DeviceKind; state: DeviceState; bounded?: true };
/** Another device that played alone when the API last heard of it. It may still sound out of reach. */
export type SoloDevice = { device_id: string; label: string; kind: DeviceKind; seen_ago_ms: number };
export type DeviceCommand =
	| { kind: 'play' } | { kind: 'pause' } | { kind: 'next' } | { kind: 'previous' }
	| { kind: 'volume'; args: { level: number } }
	| { kind: 'transfer'; args: { track_id: DeviceTrackId; position_ms: number; paused: boolean; queue: DeviceTrackId[] } };
/** A command from the mailbox, or the start a handoff delivers, tagged with that handoff's `seq`. */
export type PendingCommand = DeviceCommand & { id: number; handoff?: number; displaced?: boolean };
/** The member's newest handoff: only its destination may start playback from it. `heard` goes back on the next sync. */
export type Handoff = { seq: number; destination: string; source?: string; pending?: boolean; accepted?: boolean; heard?: number };
export type DeviceSync = {
	devices: MemberDevice[]; commands: PendingCommand[]; poll_hint_ms: number; handoff: Handoff | null;
	/** How long ago a page from an older version, which is not listed, last said that it plays. */
	older_ago_ms?: number;
	/** Undefined with an API that does not wait for such a device. */
	solo?: SoloDevice | null;
	/** How many of the member's devices may play at once. */
	max_streams?: number;
};

const DEVICES = '/v1/me/devices';
const DEVICE_KINDS: readonly unknown[] = ['desktop', 'phone', 'tablet'];
const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === 'object' && value !== null && !Array.isArray(value);
const isAmount = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value) && value >= 0;

function parseDeviceState(value: unknown): MemberDevice['state'] {
	if (!isRecord(value)) return null;
	const { track_id, paused, volume, state_ago_ms } = value;
	// A device without a song has no position either. It can still say that it is about to play.
	const position_ms = track_id === null ? 0 : value.position_ms;
	if ((track_id !== null && typeof track_id !== 'string') || !isAmount(position_ms) || typeof paused !== 'boolean' ||
		!isAmount(volume) || !isAmount(state_ago_ms)) return null;
	return { track_id, position_ms, paused, volume: Math.min(100, volume), state_ago_ms };
}

function parseDeviceCommand(value: unknown): PendingCommand | null {
	if (!isRecord(value) || !Number.isSafeInteger(value.id)) return null;
	const tag = Number.isSafeInteger(value.handoff) ? { handoff: value.handoff as number, ...(isRecord(value.args) && value.args.displaced === true && { displaced: true }) } : {};
	const command = parseCommand(value);
	return command && { id: value.id as number, ...command, ...tag };
}

function parseCommand({ kind, args }: Record<string, unknown>): DeviceCommand | null {
	if (kind === 'play' || kind === 'pause' || kind === 'next' || kind === 'previous') return { kind };
	if (!isRecord(args)) return null;
	if (kind === 'volume') return isAmount(args.level) ? { kind, args: { level: Math.min(100, args.level) } } : null;
	if (kind === 'transfer' && typeof args.track_id === 'string' && isAmount(args.position_ms) && Array.isArray(args.queue)) {
		return { kind, args: { track_id: args.track_id, position_ms: args.position_ms, paused: args.paused === true,
			queue: args.queue.filter((track): track is string => typeof track === 'string') } };
	}
	return null;
}

export function parseSolo(value: unknown): SoloDevice | null | undefined {
	if (value === null) return null;
	return isRecord(value) && typeof value.device_id === 'string' && typeof value.label === 'string' && DEVICE_KINDS.includes(value.kind) && isAmount(value.seen_ago_ms)
		? { device_id: value.device_id, label: value.label, kind: value.kind as DeviceKind, seen_ago_ms: value.seen_ago_ms } : undefined;
}

function parseDeviceSync(value: unknown): DeviceSync {
	if (!isRecord(value) || !Array.isArray(value.devices) || !Array.isArray(value.commands) || !isAmount(value.poll_hint_ms)) {
		throw new ApiError(502, 'request_failed', 'Invalid devices response');
	}
	const devices = value.devices.flatMap((row): MemberDevice[] => {
		if (!isRecord(row) || typeof row.device_id !== 'string' || typeof row.label !== 'string' ||
			!DEVICE_KINDS.includes(row.kind) || !isAmount(row.seen_ago_ms)) return [];
		return [{ device_id: row.device_id, label: row.label, kind: row.kind as DeviceKind, is_self: row.is_self === true,
			state: parseDeviceState(row.state), seen_ago_ms: row.seen_ago_ms,
			...((typeof row.queue_rev === 'string' || row.queue_rev === null) && { queue_rev: row.queue_rev }) }];
	});
	const commands = value.commands.flatMap((row) => parseDeviceCommand(row) ?? []);
	const handoff = isRecord(value.handoff) && Number.isSafeInteger(value.handoff.seq) && typeof value.handoff.destination === 'string'
		? { seq: value.handoff.seq as number, destination: value.handoff.destination,
			source: typeof value.handoff.source === 'string' ? value.handoff.source : undefined,
			pending: value.handoff.pending === true, accepted: value.handoff.accepted === true,
			heard: Number.isSafeInteger(value.handoff.heard) ? value.handoff.heard as number : undefined } : null;
	return { devices, commands, poll_hint_ms: value.poll_hint_ms, handoff, solo: parseSolo(value.solo), ...(isAmount(value.max_streams) && { max_streams: value.max_streams }), ...(isAmount(value.older_ago_ms) && { older_ago_ms: value.older_ago_ms }) };
}

export function createDevicesApi(client: ApiClient) {
	return {
		async syncDevices(body: { device_id: string; label: string; kind: DeviceKind; state?: DeviceState; queue?: DeviceQueue; queue_version?: number; accepted?: number; heard?: number; visit?: number; bounded?: true }, signal?: AbortSignal): Promise<DeviceSync> {
			return parseDeviceSync(await client.post<unknown>(`${DEVICES}/sync`, { ...body, coordinated: true, accepted: body.accepted ?? 0 }, signal));
		},
		async sendDeviceCommand(deviceId: string, command: DeviceCommand): Promise<void> {
			const { kind, ...rest } = command;
			await client.post<unknown>(`${DEVICES}/${encodeURIComponent(deviceId)}/commands`, { kind, args: 'args' in rest ? rest.args : {} });
		},
		/** Moves the member's playback to `deviceId` from `from`; with `after`, only while that is still the newest handoff. */
		async requestHandoff(deviceId: string, body: { from: string; local: boolean; after?: number; displaced?: boolean; follow?: string; solo?: 'wait' | 'cancel' }): Promise<number> {
			const reply = await client.post<unknown>(`${DEVICES}/${encodeURIComponent(deviceId)}/handoff`, body);
			if (!isRecord(reply) || !Number.isSafeInteger(reply.seq)) throw new ApiError(502, 'request_failed', 'Invalid handoff response');
			return reply.seq as number;
		},
		/** Ends that `visit` of the page. It can arrive after the browser has brought the page back, and then says nothing about the next one. */
		async forgetDevice(deviceId: string, visit: number): Promise<void> {
			await client.delete<unknown>(`${DEVICES}/${encodeURIComponent(deviceId)}`, undefined, { visit }, true);
		}
	};
}

export type DevicesApi = ReturnType<typeof createDevicesApi>;
