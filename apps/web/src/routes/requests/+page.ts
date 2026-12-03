/**
 * Track requests are client-rendered (`ssr = false`): every read is a
 * cookie-session API call that only exists in the browser, and the routes
 * answer 404 while the Worker's `TRACK_REQUESTS_ENABLED` switch is off.
 */

export const ssr = false;
