// Chromium fires `beforeinstallprompt` once; holding the event is what lets a menu entry offer the
// browser's own install dialog later. Safari and Firefox never fire it, so those members get the
// manual steps on /install.
type InstallPromptEvent = Event & {
	prompt(): Promise<void>;
	userChoice: Promise<{ outcome: 'accepted' | 'dismissed' }>;
};

function createInstall() {
	let deferred = $state.raw<InstallPromptEvent | null>(null);
	let installed = $state(false);

	return {
		/** True while the browser has offered a one-tap install. */
		get ready() {
			return deferred !== null;
		},
		/** True when this page already runs as the installed app. */
		get installed() {
			return installed;
		},
		/** Starts listening (client only). Returns the unsubscribe. */
		listen() {
			const standalone = window.matchMedia('(display-mode: standalone)');
			installed = standalone.matches;
			const onPrompt = (event: Event) => {
				event.preventDefault();
				deferred = event as InstallPromptEvent;
			};
			const onInstalled = () => {
				installed = true;
				deferred = null;
			};
			const onMode = () => (installed = standalone.matches);
			window.addEventListener('beforeinstallprompt', onPrompt);
			window.addEventListener('appinstalled', onInstalled);
			standalone.addEventListener('change', onMode);
			return () => {
				window.removeEventListener('beforeinstallprompt', onPrompt);
				window.removeEventListener('appinstalled', onInstalled);
				standalone.removeEventListener('change', onMode);
			};
		},
		/** Shows the browser's install dialog. False when there is none to show. */
		async prompt() {
			const event = deferred;
			if (!event) return false;
			deferred = null;
			await event.prompt();
			return (await event.userChoice).outcome === 'accepted';
		}
	};
}

export const install = createInstall();
