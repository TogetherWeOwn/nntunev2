let allowed: string | undefined;

export function noteProtectedPlayer(binding: string, flag: boolean): void {
	if (flag) allowed = binding;
	else if (allowed === binding) allowed = undefined;
}

export const protectedPlayerAllowed = (binding: string): boolean => allowed === binding;
