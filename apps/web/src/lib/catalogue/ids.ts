/** What the catalogue, credits, radio, playlists and hidden songs call a song. A plain string still fits any of these three types. */
export type RecordingId = string & { readonly names?: 'recording' };
/** What the player queues and opens: one published track of a recording. */
export type PlayId = string & { readonly names?: 'published track' };
/** What one device calls a song when it tells another. `wireId` writes it and `parseWire` reads it. */
export type DeviceTrackId = string & { readonly names?: 'both, for a device' };
/** One entry of the queue a device tells another: a `DeviceTrackId`, or one that also names a release. Only `queueEntry` reads it. */
export type DeviceQueueId = DeviceTrackId | (string & { readonly names?: 'both and a release, for a device' });
