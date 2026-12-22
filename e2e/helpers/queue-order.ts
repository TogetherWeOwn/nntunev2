export function queueOrderFailure(
  libraryOrder: string[],
  queueOrder: string[] | null,
): string | null {
  if (libraryOrder.length === 0) {
    return 'library is empty — ingest spec must run first (queue-order needs ingested tracks)';
  }
  if (libraryOrder.length < 2) {
    return (
      `library holds only 1 track (${libraryOrder[0] ?? '(unknown)'}) — queue-order needs ` +
      '≥2 ingested tracks in library-selection order (the synthetic fixture currently ingests one)'
    );
  }
  if (queueOrder === null) {
    return (
      'player queue is not exposed on /library/tracks (expected queue hooks queue-item and ' +
      'now-playing are missing) — the queue UI must be wired to the selected library order'
    );
  }
  if (queueOrder.length === 0) {
    return (
      `player queue is empty but the library lists ${libraryOrder.length} tracks — ` +
      'selecting the library tracks did not fill the queue'
    );
  }
  const seen = new Set<string>();
  for (const id of queueOrder) {
    if (seen.has(id)) {
      return `player queue contains a duplicate id (${id}) — queue ids must be unique`;
    }
    seen.add(id);
  }
  if (queueOrder.length !== libraryOrder.length) {
    const extra = queueOrder.filter((id) => !libraryOrder.includes(id));
    const missing = libraryOrder.filter((id) => !queueOrder.includes(id));
    const detail =
      extra.length > 0
        ? `extra queue id(s): ${extra.join(', ')}`
        : `missing queue id(s): ${missing.join(', ')}`;
    return (
      `player queue length (${queueOrder.length}) does not match library-selection length ` +
      `(${libraryOrder.length}) — ${detail}`
    );
  }
  for (let index = 0; index < libraryOrder.length; index += 1) {
    if (queueOrder[index] !== libraryOrder[index]) {
      return (
        `player queue diverges from library-selection order at position ${index}: ` +
        `expected ${libraryOrder[index]}, observed ${queueOrder[index]}`
      );
    }
  }
  return null;
}
