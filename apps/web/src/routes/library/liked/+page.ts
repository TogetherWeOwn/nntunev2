/**
 * Liked Songs is client-rendered on purpose (`ssr = false`): it joins the session-gated library
 * API with the account's hearts, which only exist in the browser.
 */

export const ssr = false;
