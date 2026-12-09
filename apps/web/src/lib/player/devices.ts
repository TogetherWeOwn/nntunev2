import type { DeviceKind, MemberDevice } from '../api/client.js';

/** Plain words for a player, such as "Chrome on Linux". Nothing here identifies the member. */
export function describeDevice(userAgent: string, touchPoints = 0): { label: string; kind: DeviceKind } {
	const ua = userAgent;
	const browser = /Edg(?:e|A|iOS)?\//.test(ua) ? 'Edge' : /OPR\/|Opera/.test(ua) ? 'Opera'
		: /Firefox\/|FxiOS\//.test(ua) ? 'Firefox' : /Chrome\/|CriOS\//.test(ua) ? 'Chrome'
		: /Safari\//.test(ua) ? 'Safari' : 'Browser';
	// iPadOS reports a Mac; only a touch screen tells them apart.
	const ipad = /iPad/.test(ua) || (/Macintosh/.test(ua) && touchPoints > 1);
	const android = /Android/.test(ua);
	const os = /iPhone/.test(ua) ? 'iPhone' : ipad ? 'iPad' : android ? 'Android' : /Windows/.test(ua) ? 'Windows'
		: /CrOS/.test(ua) ? 'ChromeOS' : /Macintosh|Mac OS/.test(ua) ? 'Mac' : /Linux|X11/.test(ua) ? 'Linux' : '';
	const kind = /iPhone/.test(ua) || (android && /Mobile/.test(ua)) ? 'phone' : ipad || android ? 'tablet' : 'desktop';
	return { label: os ? `${browser} on ${os}` : browser, kind };
}

export type Playing = Pick<MemberDevice, 'state'>;
export const isPlaying = ({ state }: Playing) => !!state && !state.paused && state.track_id !== null;

/** The player this member is listening on: the freshest state report among those that are playing. */
export function activeDevice(devices: readonly MemberDevice[]): MemberDevice | undefined {
	return devices.filter(isPlaying).sort((a, b) => a.state!.state_ago_ms - b.state!.state_ago_ms)[0];
}

/** Players with the same label get " (2)", " (3)" in a stable order so a row is never ambiguous. */
export function nameDevices(devices: readonly MemberDevice[]): MemberDevice[] {
	const byLabel = new Map<string, MemberDevice[]>();
	for (const device of devices) byLabel.set(device.label, [...(byLabel.get(device.label) ?? []), device]);
	const names = new Map<string, string>();
	for (const [label, group] of byLabel) {
		if (group.length === 1) continue;
		group.sort((a, b) => a.device_id.localeCompare(b.device_id)).forEach((device, index) => {
			if (index > 0) names.set(device.device_id, `${label} (${index + 1})`);
		});
	}
	return devices.map((device) => ({ ...device, label: names.get(device.device_id) ?? device.label }));
}

/** Where a playing report has got to: its age when sent plus `elapsed` ms since the reply arrived. */
export function positionAfter(device: MemberDevice, elapsed: number, durationMs?: number): number {
	const { state } = device;
	if (!state) return 0;
	const moved = isPlaying(device) ? state.state_ago_ms + elapsed : 0;
	const position = state.position_ms + moved;
	return durationMs ? Math.min(position, durationMs) : position;
}
