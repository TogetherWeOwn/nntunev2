import type { EngineErrorCode } from './types.js';

export class EngineError extends Error {
	readonly code: EngineErrorCode;

	constructor(code: EngineErrorCode, message: string = code, options?: ErrorOptions) {
		super(message, options);
		this.name = 'EngineError';
		this.code = code;
	}
}

export function faultCode(fault: number): EngineErrorCode | null {
	switch (fault) {
		case 0:
			return null;
		case 1:
			return 'auth';
		case 3:
			return 'unsupported';
		default:
			return 'decode';
	}
}
