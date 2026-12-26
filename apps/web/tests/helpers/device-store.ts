import type { Route } from '@playwright/test';

type Queue = { rev: string; ids: string[] };
type Row = { label: string; kind: string; state: Record<string, any> | null; stateAt: number; seenAt: number; queue?: Queue;
	reported?: number; takenSeq?: number; taken?: number };
type Handoff = { seq: number; destination: string; source: string; waits: string[]; delivered: boolean; at: number };
/** `/v1/me/devices` for one member, in memory. It answers as member_devices.rs does, handoffs included. */
export function deviceStore() {
	const rows = new Map<string, Row>();
	const inbox = new Map<string, (Record<string, unknown> & { at: number })[]>();
	// The starts handoffs delivered, in order.
	const transfers: { queue: string[]; track_id: string; position_ms: number }[] = [];
	let id = 0, clock = 0, current: Handoff | undefined;
	const live = (device: string) => Date.now() - (rows.get(device)?.seenAt ?? -Infinity) < 45_000;
	const paused = (row: Row | undefined) => row?.state?.paused ?? true;
	// As STEP_SQL: a device answers handoff `seq` with a paused report that has heard of it, or without `heard`, with
	// one after the sync that first showed it.
	const answered = (device: string, seq: number) => {
		const row = rows.get(device);
		return !!row && (row.takenSeq ?? 0) >= seq && paused(row) && (row.reported ?? 0) > (row.taken ?? Infinity);
	};
	const post = (target: string, body: Record<string, unknown>) =>
		inbox.set(target, [...(inbox.get(target) ?? []), { ...body, id: ++id, at: Date.now() }]);
	const store = {
		rows, transfers,
		sync(body: { device_id: string; label: string; kind: string; state?: Record<string, unknown>; queue?: Queue; accepted?: number; heard?: number }) {
			const now = Date.now(), self = body.device_id, row = rows.get(self);
			const mine: Row = { ...row, label: body.label, kind: body.kind, state: body.state ?? row?.state ?? null,
				stateAt: body.state ? now : row?.stateAt ?? now, seenAt: now, queue: body.queue ?? row?.queue,
				reported: body.state ? ++clock : row?.reported };
			rows.set(self, mine);
			const h = current, knows = body.heard === undefined || (paused(mine) && body.heard >= (h?.seq ?? 0));
			if (h && h.destination !== self && mine.takenSeq !== h.seq && knows) Object.assign(mine, { takenSeq: h.seq, taken: body.heard === undefined ? ++clock : 0 });
			if (h?.delivered && h.destination === self && body.accepted === h.seq) mine.takenSeq = h.seq;
			if (h?.delivered && h.destination === self && body.state && (knows || !paused(mine))) h.waits = paused(mine) ? [] : [self];
			if (h && !h.delivered && answered(self, h.seq)) h.waits = h.waits.filter((id) => id !== self);
			let start: Record<string, unknown> | undefined;
			if (h && rows.get(h.source)?.state?.track_id && h.destination === self && !h.delivered && now - h.at < 30_000 && h.waits.every((wait) => !live(wait) || answered(wait, h.seq))) {
				h.delivered = true;
				h.waits = [self];
				const source = rows.get(h.source), track = source?.state?.track_id as string | undefined;
				if (h.source === self) start = { id: -h.seq, kind: 'play', args: {}, handoff: h.seq };
				else if (track) {
					const args = { track_id: track, position_ms: source!.state!.position_ms, paused: false, queue: source!.queue?.ids ?? [] };
					transfers.push(args);
					start = { id: -h.seq, kind: 'transfer', args, handoff: h.seq };
				}
			}
			const commands = [...(inbox.get(self) ?? []).filter(({ at }) => now - at < 30_000).map(({ at, ...command }) => command),
				...(start ? [start] : [])];
			inbox.delete(self);
			const devices = [...rows].filter(([device_id]) => live(device_id)).map(([device_id, row]) => ({
				device_id, label: row.label, kind: row.kind, is_self: device_id === self, seen_ago_ms: now - row.seenAt,
				state: row.state && { ...row.state, state_ago_ms: now - row.stateAt }, queue_rev: row.queue?.rev ?? null }));
			return { devices, commands, poll_hint_ms: devices.length > 1 ? 2_000 : 15_000,
				handoff: h ? { seq: h.seq, destination: h.destination, source: h.source, heard: h.destination !== self || h.delivered ? h.seq : h.seq - 1,
				accepted: h.delivered && rows.get(h.destination)?.takenSeq === h.seq,
				pending: h.delivered ? h.waits.includes(h.destination) : now - h.at < 30_000 } : null };
		},
		command(target: string, body: Record<string, any>) {
			post(target, body);
		},
		// As UNSYNCED_SQL: what a device says on the start route while its device syncs fail, and whether it has to stop.
		report(self: string, said: { label: string; kind: string; state: Record<string, any> }): boolean {
			const now = Date.now(), asked = inbox.get(self) ?? [];
			rows.set(self, { ...rows.get(self), ...said, stateAt: now, seenAt: now, reported: ++clock });
			if (!said.state.paused) return asked.some(({ kind, at }) => kind === 'pause' && now - at < 30_000);
			inbox.set(self, asked.filter(({ kind }) => kind !== 'pause'));
			if (current && !(current.delivered && current.destination === self)) current.waits = current.waits.filter((id) => id !== self);
			return false;
		},
		// As HANDOFF_SQL: 404 for a device that is not live (or a source with no track), 409 for a stale fallback.
		handoff(to: string, { from, after, local, follow }: { follow?: string; from: string; after?: number; local: boolean }): { status: number; seq?: number } {
			if (typeof local !== 'boolean') return { status: 400 };
			if (!live(to) || !live(from) || !rows.get(from)?.state?.track_id) return { status: 404 };
			const prev = current;
			if (after !== undefined && (prev?.seq !== after || prev.delivered)) return { status: 409 };
			const startHeld = (device: string) => (inbox.get(device) ?? [])
				.some(({ kind, at }) => (kind === 'play' || kind === 'transfer') && Date.now() - at < 30_000);
			const sounding = [...rows.keys()].filter((device) => !paused(rows.get(device)) || startHeld(device));
			const carried = prev ? prev.waits.filter((wait) => prev.delivered || !answered(wait, prev.seq)) : [];
			let source = from;
			if (prev?.delivered && !local && (prev.source === from || follow === prev.destination) && prev.destination !== to && paused(rows.get(from)) &&
				((rows.get(prev.destination)?.takenSeq === prev.seq && rows.get(prev.destination)?.state?.track_id) || (follow === prev.destination &&
					prev.waits.includes(prev.destination) && (prev.source === prev.destination || !rows.has(prev.destination))))) {
				source = prev.destination;
			} else if (prev && !prev.delivered && after === undefined && to === from && prev.destination === to && prev.waits.includes(prev.source)) {
				source = prev.source;
			}
			const waits = [...new Set([source, ...sounding, ...carried])].filter((wait) => wait !== to).sort();
			current = { seq: (prev?.seq ?? 0) + 1, destination: to, source, waits, delivered: false, at: Date.now() };
			for (const wait of waits) post(wait, { kind: 'pause', args: {} });
			return { status: 200, seq: current.seq };
		}
	};
	/** Answers any request under `/v1/me/devices/`. */
	function answer(route: Route): Promise<void> {
		const call = route.request(), [target, action] = new URL(call.url()).pathname.split('/').slice(4);
		if (target === 'sync') return route.fulfill({ json: store.sync(call.postDataJSON()) });
		if (action === 'commands') { store.command(target!, call.postDataJSON()); return route.fulfill({ status: 202, json: { ok: true } }); }
		if (action !== 'handoff') return route.fulfill({ status: 204 });
		const { status, seq } = store.handoff(target!, call.postDataJSON());
		return route.fulfill(seq ? { json: { seq } } : { status, json: { code: status === 409 ? 'conflict' : 'not_found', message: 'refused', retryable: false } });
	}
	return { ...store, answer };
}
