import { createHash } from 'node:crypto';

// Mirrors .github/scripts/site_catalogue.py: uuid5 ids under a fixed namespace.
const NAMESPACE = Buffer.from('6a1b0b1e5e7a4c1d8b1a0f1e7e5a0001', 'hex');

export function mbid(...parts) {
  const hash = createHash('sha1').update(NAMESPACE).update(parts.join(':')).digest();
  hash[6] = (hash[6] & 0x0f) | 0x50;
  hash[8] = (hash[8] & 0x3f) | 0x80;
  const hex = hash.subarray(0, 16).toString('hex');
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}
