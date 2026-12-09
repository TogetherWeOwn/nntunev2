/**
 * Cloudflare Turnstile widget loader. The API asks for a challenge only while
 * an admin switch is on, and answers `turnstile_required` with the public
 * site key; this module turns that key into a token. The widget stays hidden
 * unless Cloudflare needs the member to interact.
 */
export const TURNSTILE_ORIGIN = 'https://challenges.cloudflare.com';
const SCRIPT_SRC = `${TURNSTILE_ORIGIN}/turnstile/v0/api.js?render=explicit`;
const SOLVE_TIMEOUT_MS = 120_000;

export type ChallengeAction = 'signin' | 'play';
/** Solve one challenge and resolve with its single-use token. */
export type SolveChallenge = (siteKey: string, action: ChallengeAction) => Promise<string>;

interface WidgetApi {
	render(host: HTMLElement, options: Record<string, unknown>): string;
	execute(widgetId: string): void;
	remove(widgetId: string): void;
}

let loading: Promise<WidgetApi> | undefined;

function loadWidgetApi(): Promise<WidgetApi> {
	loading ??= new Promise<WidgetApi>((resolve, reject) => {
		const ready = () => (window as Window & { turnstile?: WidgetApi }).turnstile;
		const script = document.createElement('script');
		script.src = SCRIPT_SRC;
		script.async = true;
		script.onload = () => {
			const api = ready();
			if (api) resolve(api);
			else reject(new Error('Turnstile did not load'));
		};
		script.onerror = () => reject(new Error('Turnstile did not load'));
		document.head.append(script);
	}).catch((error: unknown) => {
		loading = undefined;
		throw error;
	});
	return loading;
}

export const solveChallenge: SolveChallenge = async (siteKey, action) => {
	const api = await loadWidgetApi();
	const host = document.createElement('div');
	host.style.cssText = 'position:fixed;bottom:1rem;left:50%;transform:translateX(-50%);z-index:2147483647';
	document.body.append(host);
	let widgetId: string | undefined;
	try {
		return await new Promise<string>((resolve, reject) => {
			const timer = setTimeout(() => reject(new Error('Turnstile timed out')), SOLVE_TIMEOUT_MS);
			const fail = () => {
				clearTimeout(timer);
				reject(new Error('Turnstile failed'));
			};
			widgetId = api.render(host, {
				sitekey: siteKey,
				action,
				execution: 'execute',
				appearance: 'interaction-only',
				callback: (token: string) => {
					clearTimeout(timer);
					resolve(token);
				},
				'error-callback': fail,
				'timeout-callback': fail,
				'unsupported-callback': fail
			});
			api.execute(widgetId);
		});
	} finally {
		if (widgetId !== undefined) api.remove(widgetId);
		host.remove();
	}
};
