// The one origin that may serve member pages besides nntune.com and staging: a PR preview's own workers.dev site.
export function previewSiteOrigin(value: string | undefined): string {
	try {
		const url = new URL(value ?? '');
		return url.protocol === 'https:' && url.hostname.endsWith('.workers.dev') && url.origin === value ? value : '';
	} catch {
		return '';
	}
}
