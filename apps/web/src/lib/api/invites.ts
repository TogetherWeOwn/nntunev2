export function isMemberInviteCode(code: unknown): code is string {
	return typeof code === 'string' && code.length === 22 && /^[A-Za-z0-9_-]{22}$/.test(code);
}
