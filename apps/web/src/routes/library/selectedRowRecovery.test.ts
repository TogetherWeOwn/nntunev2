import { expect, test } from 'vitest';
import { selectedRowRecoveryIds } from './selectedRowRecovery.js';

test('finds nearest surviving rows in display order, not selection order', () => {
	expect(selectedRowRecoveryIds(['a', 'skip', 'removed', 'skip2', 'b', 'c'], 'removed', ['c', 'a', 'b', 'hidden']))
		.toEqual({ nextId: 'b', previousId: 'a' });
});

test('handles missing, first, last and only removed rows', () => {
	expect(selectedRowRecoveryIds(['a', 'b'], 'missing', ['a', 'b']))
		.toEqual({ nextId: null, previousId: null });
	expect(selectedRowRecoveryIds(['a', 'b'], 'a', ['b']))
		.toEqual({ nextId: 'b', previousId: null });
	expect(selectedRowRecoveryIds(['a', 'b'], 'b', ['a']))
		.toEqual({ nextId: null, previousId: 'a' });
	expect(selectedRowRecoveryIds(['a'], 'a', []))
		.toEqual({ nextId: null, previousId: null });
});
