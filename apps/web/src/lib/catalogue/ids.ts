/** What the catalogue, credits, radio, playlists and hidden songs call a song. A plain string still fits any of these three types. */
export type RecordingId = string & { readonly names?: 'recording' };
/** What the player queues and opens: one published track of a recording. */
export type PlayId = string & { readonly names?: 'published track' };
/** The song a member pressed. It plays even when it is hidden, so Play and Shuffle can't make one. */
export type PickedId = PlayId & { readonly from: 'a row pressed in TrackTable. To play a list, use playAll' };
/** What one device calls a song when it tells another. `wireId` writes it and `parseWire` reads it. */
export type DeviceTrackId = string & { readonly names?: 'both, for a device' };
