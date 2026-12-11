const KEY = 'nntune:signed-in-email';

export function stashSignedInEmail(email: string): void {
	try {
		sessionStorage.setItem(KEY, email);
	} catch {}
}

export function readSignedInEmail(): string | null {
	try {
		return sessionStorage.getItem(KEY);
	} catch {
		return null;
	}
}

export function clearSignedInEmail(): void {
	try {
		sessionStorage.removeItem(KEY);
	} catch {}
}
