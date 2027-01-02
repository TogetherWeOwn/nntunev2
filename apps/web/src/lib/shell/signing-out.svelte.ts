export type SignOutScope = 'local' | 'everywhere';

/** Shared tab-wide state while any sign-out control is active or waiting on playlist edits. */
class SigningOutState {
	scope = $state<SignOutScope | null>(null);
	private active: symbol | null = null;

	get now(): boolean {
		return this.scope !== null;
	}

	begin(scope: SignOutScope): symbol | null {
		if (this.active !== null) return null;
		const token = Symbol(scope);
		this.active = token;
		this.scope = scope;
		return token;
	}

	end(token: symbol): void {
		if (this.active !== token) return;
		this.active = null;
		this.scope = null;
	}
}

export const signingOut = new SigningOutState();
