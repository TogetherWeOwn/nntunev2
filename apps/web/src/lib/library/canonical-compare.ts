export interface FindNeedle {
	readonly literal: string;
	readonly canonical: string;
}

export function findNeedle(query: string): FindNeedle {
	const literal = query.trim().toLowerCase();
	return { literal, canonical: literal.normalize('NFC') };
}

export function canonicalMetadata(value: string): string {
	return value.toLowerCase().normalize('NFC');
}

export function literalId(id: string): string {
	return id.toLowerCase();
}
