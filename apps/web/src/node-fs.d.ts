// File APIs used by the build adapter and the tests that read shipped CSS.
// The web package does not depend on @types/node.
declare module 'node:fs' {
	export function mkdirSync(path: string, options: { recursive: true }): string | undefined;
	export function readFileSync(path: string | URL, encoding: 'utf8'): string;
	export function readFileSync(path: string | URL): Uint8Array<ArrayBuffer>;
	export function renameSync(oldPath: string, newPath: string): void;
	export function unlinkSync(path: string): void;
	export function writeFileSync(path: string, data: string): void;
}
