export interface ToastAction {
	label: string;
	run: () => void;
}

export interface Toast {
	alert?: true;
	id: number;
	message: string;
	action?: ToastAction;
	requestId?: string;
}

export const TOAST_DURATION_MS = 8000;
const MAX_ACTIVE_TOASTS = 8;
const MAX_TIMER_DELAY_MS = 2_147_483_647;

type ToastListener = (toasts: readonly Toast[]) => void;

let nextId = 1;
let active: Toast[] = [];
const listeners = new Set<ToastListener>();
const timers = new Map<number, ReturnType<typeof setTimeout>>();

function emit(): void {
	const snapshot = [...active];
	for (const listener of listeners) {
		try {
			listener(snapshot);
		} catch {}
	}
}

export function onToasts(listener: ToastListener): () => void {
	listeners.add(listener);
	try {
		listener([...active]);
	} catch {}
	return () => {
		listeners.delete(listener);
	};
}

export function readToasts(): Toast[] {
	return [...active];
}

function clearTimer(id: number): void {
	const timer = timers.get(id);
	if (timer !== undefined) {
		clearTimeout(timer);
		timers.delete(id);
	}
}

function scheduleDismiss(id: number, durationMs: number): void {
	clearTimer(id);
	timers.set(
		id,
		setTimeout(() => {
			timers.delete(id);
			dismissToast(id);
		}, durationMs)
	);
}

export function pushToast(
	message: string,
	options: { alert?: true; action?: ToastAction; durationMs?: number; requestId?: string } = {}
): () => void {
	const requested = options.durationMs ?? TOAST_DURATION_MS;
	const durationMs = Number.isFinite(requested) && requested <= MAX_TIMER_DELAY_MS ? requested : TOAST_DURATION_MS;
	const toast: Toast = { id: nextId++, message, ...(options.action ? { action: options.action } : {}) };
	if (options.alert) toast.alert = true;
	if (options.requestId) toast.requestId = options.requestId;
	if (active.length === MAX_ACTIVE_TOASTS) clearTimer(active.shift()!.id);
	active.push(toast);
	if (durationMs > 0) scheduleDismiss(toast.id, durationMs);
	emit();
	return () => dismissToast(toast.id);
}

export function dismissToast(id: number): void {
	clearTimer(id);
	if (!active.some((toast) => toast.id === id)) return;
	active = active.filter((toast) => toast.id !== id);
	emit();
}

export function clearToasts(): void {
	for (const id of timers.keys()) clearTimer(id);
	if (active.length === 0) return;
	active = [];
	emit();
}

export function showRequestReference(requestId: string | undefined): void {
	if (!requestId || typeof window === 'undefined' || active.some((toast) => toast.requestId === requestId)) return;
	pushToast('', { requestId });
}
