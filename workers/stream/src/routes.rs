//! Fail-closed HTTP routing decisions for the stream Worker.
//!
//! Portable core (no `worker` dependency) so native `cargo test` pins the
//! exact statuses the wasm32-only [`crate::runtime`] adapter renders: the
//! Worker's public fetch serves playback and forwards the source callback
//! ([`decide_public_route`]) and stays `404` for everything else. The pool
//! routes answer `404` off-route, `400` without an owner-named instance,
//! and retryable `503` until provider configuration is wired. A status
//! change here (including the `503` → `200` mutant) turns the native suite
//! red long before deploy.

use std::{
    future::{poll_fn, Future},
    pin::pin,
    task::Poll,
};

/// Durable Object class name. Must match `class_name` in
/// `workers/stream/wrangler.toml` and the `pub struct` in `src/runtime.rs`
/// (pinned by `do_class_name_matches_wrangler_and_runtime`).
pub const DO_CLASS_NAME: &str = "NntpPool";

/// Probe route: method and path the pool Durable Object serves.
pub const PROBE_METHOD: &str = "POST";
/// Probe route: method and path the pool Durable Object serves.
pub const PROBE_PATH: &str = "/probe";
/// Body route: path the pool Durable Object serves (same `POST` method).
pub const BODY_PATH: &str = "/body";
/// Delivered-interval route: path the pool Durable Object serves (same
/// `POST` method). The public play route reports each completed range
/// response's client-written bytes here (`crate::delivered`); there is no
/// public route to it — only the stream Worker itself calls it, through
/// its own Durable Object binding.
pub const DELIVERED_PATH: &str = "/delivered";

/// Play route: method the public Worker fetch serves.
pub const PLAY_METHOD: &str = "GET";
/// Play route: path prefix the public Worker fetch serves; the remainder
/// is the track id (`/play/<track_id>`).
pub const PLAY_PATH_PREFIX: &str = "/play/";
/// Exact public path forwarded to the API's signed source callback handler.
pub const SOURCE_CALLBACK_PATH: &str = "/v1/internal/request-fulfilment/source-callback";

/// Fallback for an unmatched public Worker request.
pub const PUBLIC_FETCH_STATUS: u16 = 404;
/// Fallback body for an unmatched public Worker request.
pub const PUBLIC_FETCH_BODY: &str = "not found";

/// Off-route (or wrong-method) pool request.
pub const NOT_FOUND_STATUS: u16 = 404;
/// Off-route (or wrong-method) pool request.
pub const NOT_FOUND_BODY: &str = "not found";
/// Probe on an instance without an owner name (`id_from_name(user_id)`).
pub const OWNER_MISSING_STATUS: u16 = 400;
/// Probe on an instance without an owner name (`id_from_name(user_id)`).
pub const OWNER_MISSING_BODY: &str = r#"{"error":"bad_request"}"#;
/// Probe on a named instance before provider wiring lands (retryable).
pub const PROVIDER_UNAVAILABLE_STATUS: u16 = 503;
/// Probe on a named instance before provider wiring lands (retryable).
pub const PROVIDER_UNAVAILABLE_BODY: &str = r#"{"error":"provider_unavailable"}"#;

/// Adapter action for one Durable Object request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeAction {
    /// Return the supplied portable route decision without running a probe.
    Respond(ProbeDecision),
    /// Run request validation and probe execution.
    RunProbe,
}

/// Pool probe outcome for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeDecision {
    /// Wrong method or path: no such route.
    NotFound,
    /// Right route but the instance has no owner name.
    OwnerMissing,
    /// Right route, named instance, provider wiring not yet present.
    ProviderUnavailable,
}

impl ProbeDecision {
    /// HTTP status the adapter must render for this outcome.
    pub fn status(self) -> u16 {
        match self {
            ProbeDecision::NotFound => NOT_FOUND_STATUS,
            ProbeDecision::OwnerMissing => OWNER_MISSING_STATUS,
            ProbeDecision::ProviderUnavailable => PROVIDER_UNAVAILABLE_STATUS,
        }
    }

    /// Response body the adapter must render for this outcome.
    pub fn body(self) -> &'static str {
        match self {
            ProbeDecision::NotFound => NOT_FOUND_BODY,
            ProbeDecision::OwnerMissing => OWNER_MISSING_BODY,
            ProbeDecision::ProviderUnavailable => PROVIDER_UNAVAILABLE_BODY,
        }
    }
}

/// Adapter action for one Durable Object request, across the pool routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolAction {
    /// Return the supplied portable route decision without running anything.
    Respond(ProbeDecision),
    /// Run request validation and probe execution (`POST /probe`).
    RunProbe,
    /// Run request validation and body execution (`POST /body`).
    RunBody,
    /// Run request validation for one delivered-interval report
    /// (`POST /delivered`).
    RunDelivered,
}

/// Decide what one Durable Object request runs: the probe route, the body
/// route, the delivered route, or a portable refusal. Exact method+path
/// only, and a right-route request on an owner-less instance is refused
/// before any dial.
pub fn decide_pool_action(method: &str, path: &str, has_owner_name: bool) -> PoolAction {
    if method != PROBE_METHOD || (path != PROBE_PATH && path != BODY_PATH && path != DELIVERED_PATH)
    {
        return PoolAction::Respond(ProbeDecision::NotFound);
    }
    if !has_owner_name {
        return PoolAction::Respond(ProbeDecision::OwnerMissing);
    }
    if path == BODY_PATH {
        PoolAction::RunBody
    } else if path == DELIVERED_PATH {
        PoolAction::RunDelivered
    } else {
        PoolAction::RunProbe
    }
}

/// Decide whether the adapter returns a route response or executes a probe.
pub fn decide_probe_action(method: &str, path: &str, has_owner_name: bool) -> ProbeAction {
    match decide_probe(method, path, has_owner_name) {
        ProbeDecision::NotFound => ProbeAction::Respond(ProbeDecision::NotFound),
        ProbeDecision::OwnerMissing => ProbeAction::Respond(ProbeDecision::OwnerMissing),
        ProbeDecision::ProviderUnavailable => ProbeAction::RunProbe,
    }
}

/// Dispatch the portable route action through the adapter's response or probe handler.
pub async fn dispatch_probe<T, F, Fut>(
    action: ProbeAction,
    respond: impl FnOnce(ProbeDecision) -> T,
    run_probe: F,
) -> T
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    match action {
        ProbeAction::Respond(decision) => respond(decision),
        ProbeAction::RunProbe => run_probe().await,
    }
}

/// Decide the pool probe outcome from the request method/path and whether
/// the Durable Object instance carries an owner name.
pub fn decide_probe(method: &str, path: &str, has_owner_name: bool) -> ProbeDecision {
    if method != PROBE_METHOD || path != PROBE_PATH {
        return ProbeDecision::NotFound;
    }
    if !has_owner_name {
        return ProbeDecision::OwnerMissing;
    }
    ProbeDecision::ProviderUnavailable
}

/// Decide the public Worker fetch response for a non-play request.
pub fn decide_public_fetch() -> (u16, &'static str) {
    (PUBLIC_FETCH_STATUS, PUBLIC_FETCH_BODY)
}

/// What one public Worker fetch request runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicRoute {
    /// The play route for this track (`GET /play/<track_id>`); grant
    /// verification and serving are `crate::play_route`'s.
    Play { track_id: String },
    /// The API verifies this notice and updates its owner request queue.
    SourceCallback,
    /// Everything else: the [`decide_public_fetch`] `404`.
    NotFound,
}

/// Extract the track id from a play-route path. The id must pass the same
/// field rule the usage ledger keys on (`[A-Za-z0-9_-]`, 1..=512 bytes),
/// which also rejects extra path segments, `%` escapes, and dots — a path
/// that cannot name a meterable track is simply not the play route.
pub fn parse_play_path(path: &str) -> Option<String> {
    let track_id = path.strip_prefix(PLAY_PATH_PREFIX)?;
    crate::meter::is_valid_key_field(track_id, 512).then(|| track_id.to_string())
}

/// Decide what one public Worker fetch request runs. Playback accepts GET,
/// the source callback accepts POST, and the Durable Object routes stay private.
pub fn decide_public_route(method: &str, path: &str) -> PublicRoute {
    if method == "POST" && path == SOURCE_CALLBACK_PATH {
        return PublicRoute::SourceCallback;
    }
    if method != PLAY_METHOD {
        return PublicRoute::NotFound;
    }
    match parse_play_path(path) {
        Some(track_id) => PublicRoute::Play { track_id },
        None => PublicRoute::NotFound,
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) mod source_callback {
    const TIMESTAMP: &str = "x-signature-timestamp";
    const SIGNATURE: &str = "x-signature";
    // Match the API receiver's maximum notice size.
    const MAX_NOTICE_BYTES: usize = 4096;

    pub(crate) fn signed_headers(
        has_query: bool,
        mut header: impl FnMut(&str) -> Option<String>,
    ) -> Result<[(&'static str, String); 2], u16> {
        if has_query {
            return Err(404);
        }
        let (Some(timestamp), Some(signature)) = (header(TIMESTAMP), header(SIGNATURE)) else {
            return Err(401);
        };
        Ok([(TIMESTAMP, timestamp), (SIGNATURE, signature)])
    }

    pub(crate) fn append_chunk(body: &mut Vec<u8>, chunk: &[u8]) -> Result<(), u16> {
        if body.len().saturating_add(chunk.len()) > MAX_NOTICE_BYTES {
            return Err(400);
        }
        body.extend_from_slice(chunk);
        Ok(())
    }

    pub(crate) fn reply_status(upstream: Option<u16>) -> u16 {
        match upstream {
            Some(status @ (204 | 400 | 401 | 404)) => status,
            _ => 503,
        }
    }
}

/// Race a provider handshake against its operation deadline.
pub async fn dial_before_deadline<T>(
    deadline: impl Future<Output = ()>,
    dial: impl Future<Output = nntune_core::Result<T>>,
) -> nntune_core::Result<T> {
    let (mut deadline, mut dial) = (pin!(deadline), pin!(dial));
    poll_fn(|cx| {
        if deadline.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(nntune_core::Error::Io(
                std::io::ErrorKind::TimedOut.into(),
            )));
        }
        dial.as_mut().poll(cx)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_line(text: &str, line: &str) -> bool {
        text.lines().any(|candidate| candidate.trim() == line)
    }

    fn non_doc_attributes(attrs: &[syn::Attribute]) -> Vec<String> {
        attrs
            .iter()
            .filter(|attribute| !attribute.path().is_ident("doc"))
            .map(tokens)
            .collect()
    }

    #[test]
    fn public_fetch_stays_not_found() {
        assert_eq!(decide_public_fetch(), (404, "not found"));
    }

    #[test]
    fn public_callback_route_requires_exact_post_path() {
        assert_eq!(
            decide_public_route("POST", SOURCE_CALLBACK_PATH),
            PublicRoute::SourceCallback
        );
        for (method, path) in [
            ("GET", SOURCE_CALLBACK_PATH),
            ("HEAD", SOURCE_CALLBACK_PATH),
            ("POST", "/v1/internal/request-fulfilment/source-callback/"),
            (
                "POST",
                "/v1/internal/request-fulfilment/source-callback-extra",
            ),
            ("POST", "/v1/track-requests"),
        ] {
            assert_eq!(decide_public_route(method, path), PublicRoute::NotFound);
        }
    }

    #[test]
    fn callback_requires_both_signature_headers_and_rejects_queries() {
        assert_eq!(
            source_callback::signed_headers(true, |_| unreachable!()),
            Err(404)
        );
        for present in ["x-signature-timestamp", "x-signature"] {
            assert_eq!(
                source_callback::signed_headers(false, |name| {
                    (name == present).then(|| "value".to_owned())
                }),
                Err(401)
            );
        }
        assert_eq!(
            source_callback::signed_headers(false, |name| match name {
                "x-signature-timestamp" => Some("123".to_owned()),
                "x-signature" => Some("tag".to_owned()),
                _ => panic!("unexpected forwarded header {name}"),
            }),
            Ok([
                ("x-signature-timestamp", "123".to_owned()),
                ("x-signature", "tag".to_owned()),
            ])
        );
    }

    #[test]
    fn callback_body_preserves_raw_chunks_and_refuses_bytes_past_4096() {
        let mut body = Vec::new();
        assert_eq!(
            source_callback::append_chunk(&mut body, &[0; 4097]),
            Err(400)
        );
        assert!(body.is_empty());

        let first = [0xff; 2048];
        let second = [0x00; 2048];
        assert_eq!(source_callback::append_chunk(&mut body, &first), Ok(()));
        assert_eq!(source_callback::append_chunk(&mut body, &second), Ok(()));
        assert_eq!(source_callback::append_chunk(&mut body, &[0xab]), Err(400));
        assert_eq!(&body[..2048], &first);
        assert_eq!(&body[2048..], &second);
    }

    #[test]
    fn callback_only_passes_through_the_receiver_statuses() {
        for status in [204, 400, 401, 404] {
            assert_eq!(source_callback::reply_status(Some(status)), status);
        }
        for upstream in [None, Some(200), Some(302), Some(500), Some(503)] {
            assert_eq!(source_callback::reply_status(upstream), 503);
        }
    }

    #[test]
    fn public_route_serves_only_get_play_with_a_meterable_track_id() {
        assert_eq!(
            decide_public_route("GET", "/play/track-9"),
            PublicRoute::Play {
                track_id: "track-9".to_string()
            }
        );
        assert_eq!(PLAY_METHOD, "GET");
        assert_eq!(PLAY_PATH_PREFIX, "/play/");
        for (method, path) in [
            ("POST", "/play/track-9"),
            ("HEAD", "/play/track-9"),
            ("get", "/play/track-9"),
            ("GET", "/play"),
            ("GET", "/play/"),
            ("GET", "/play/track-9/extra"),
            ("GET", "/play/track.9"),
            ("GET", "/play/track%209"),
            ("GET", "/play/tr ack"),
            ("GET", "/PLAY/track-9"),
            // The Durable Object routes are never public.
            ("GET", "/probe"),
            ("GET", "/body"),
            ("GET", "/delivered"),
            ("GET", "/"),
            ("GET", ""),
        ] {
            assert_eq!(
                decide_public_route(method, path),
                PublicRoute::NotFound,
                "{method} {path}"
            );
        }
        // A 513-byte id exceeds the ledger field rule: not the play route.
        let long = format!("/play/{}", "t".repeat(513));
        assert_eq!(decide_public_route("GET", &long), PublicRoute::NotFound);
        assert_eq!(
            parse_play_path("/play/track-9"),
            Some("track-9".to_string())
        );
        assert_eq!(parse_play_path("/play/"), None);
    }

    #[test]
    fn probe_needs_exact_post_and_path() {
        // Off-route and wrong-method requests never reach the owner or
        // provider checks: plain 404 either way.
        for (method, path) in [
            ("GET", "/probe"),
            ("PUT", "/probe"),
            ("POST", "/"),
            ("POST", "/other"),
            ("POST", "/probe/"),
            ("POST", "/PROBE"),
            ("post", "/probe"),
            ("", ""),
        ] {
            let decision = decide_probe(method, path, true);
            assert_eq!(decision, ProbeDecision::NotFound, "{method} {path}");
            assert_eq!(decision.status(), 404, "{method} {path}");
            assert_eq!(decision.body(), "not found", "{method} {path}");
        }
        let decision = decide_probe("POST", "/probe", true);
        assert_eq!(decision, ProbeDecision::ProviderUnavailable);
    }

    #[test]
    fn probe_without_owner_name_is_bad_request() {
        let decision = decide_probe("POST", "/probe", false);
        assert_eq!(decision, ProbeDecision::OwnerMissing);
        assert_eq!(decision.status(), 400);
        assert_eq!(decision.body(), r#"{"error":"bad_request"}"#);
    }

    #[test]
    fn probe_with_owner_fails_closed_with_retryable_provider_unavailable() {
        // The executed mutant `503 -> 200` stayed green with no test pinning
        // this: assert the exact fail-closed status and body.
        let decision = decide_probe("POST", "/probe", true);
        assert_eq!(decision, ProbeDecision::ProviderUnavailable);
        assert_eq!(decision.status(), 503);
        assert_ne!(
            decision.status(),
            200,
            "provider wiring is absent: never 200"
        );
        assert_eq!(decision.body(), r#"{"error":"provider_unavailable"}"#);
    }

    #[test]
    fn probe_dispatch_distinguishes_rejection_from_probe_execution() {
        assert_eq!(
            decide_probe_action("GET", "/probe", true),
            ProbeAction::Respond(ProbeDecision::NotFound)
        );
        assert_eq!(
            decide_probe_action("POST", "/probe", false),
            ProbeAction::Respond(ProbeDecision::OwnerMissing)
        );
        assert_eq!(
            decide_probe_action("POST", "/probe", true),
            ProbeAction::RunProbe
        );
    }

    #[test]
    fn pool_action_routes_probe_and_body_and_nothing_else() {
        assert_eq!(
            decide_pool_action("POST", "/probe", true),
            PoolAction::RunProbe
        );
        assert_eq!(
            decide_pool_action("POST", "/body", true),
            PoolAction::RunBody
        );
        assert_eq!(
            decide_pool_action("POST", "/delivered", true),
            PoolAction::RunDelivered
        );
        for (method, path) in [
            ("GET", "/body"),
            ("POST", "/body/"),
            ("POST", "/BODY"),
            ("GET", "/delivered"),
            ("POST", "/delivered/"),
            ("POST", "/play/track-9"),
            ("POST", "/other"),
        ] {
            assert_eq!(
                decide_pool_action(method, path, true),
                PoolAction::Respond(ProbeDecision::NotFound),
                "{method} {path}"
            );
        }
        assert_eq!(
            decide_pool_action("POST", "/body", false),
            PoolAction::Respond(ProbeDecision::OwnerMissing)
        );
        assert_eq!(
            decide_pool_action("POST", "/delivered", false),
            PoolAction::Respond(ProbeDecision::OwnerMissing)
        );
        assert_eq!(BODY_PATH, "/body");
        assert_eq!(DELIVERED_PATH, "/delivered");
    }

    #[tokio::test]
    async fn dispatch_runs_the_selected_response_or_probe_handler() {
        let render = |decision: ProbeDecision| (decision.status(), decision.body());
        let run_probe = || async { (200, "probe ran") };

        assert_eq!(
            dispatch_probe(
                ProbeAction::Respond(ProbeDecision::NotFound),
                render,
                run_probe
            )
            .await,
            (404, "not found")
        );
        assert_eq!(
            dispatch_probe(
                ProbeAction::Respond(ProbeDecision::OwnerMissing),
                render,
                run_probe
            )
            .await,
            (400, r#"{"error":"bad_request"}"#)
        );
        assert_eq!(
            dispatch_probe(ProbeAction::RunProbe, render, run_probe).await,
            (200, "probe ran")
        );
    }

    fn tokens<T: quote::ToTokens>(value: &T) -> String {
        value.to_token_stream().to_string()
    }

    #[test]
    fn wasm_adapter_uses_dispatch_and_preserves_worker_status_rendering() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let runtime = std::fs::read_to_string(dir.join("src/runtime.rs")).expect("read runtime.rs");
        let parsed = syn::parse_file(&runtime).expect("parse runtime.rs");
        assert!(
            non_doc_attributes(&parsed.attrs).is_empty(),
            "runtime.rs must not have inner attributes that can disable its Worker exports"
        );

        let lib = std::fs::read_to_string(dir.join("src/lib.rs")).expect("read lib.rs");
        let parsed_lib = syn::parse_file(&lib).expect("parse lib.rs");
        let runtime_module = parsed_lib
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == "runtime" => Some(module),
                _ => None,
            })
            .expect("runtime module declaration");
        let wasm_cfg: syn::Attribute = syn::parse_quote!(#[cfg(target_arch = "wasm32")]);
        assert_eq!(
            non_doc_attributes(&runtime_module.attrs),
            vec![tokens(&wasm_cfg)],
            "runtime module must be enabled only by the wasm32 target cfg"
        );

        let public_fetch = parsed
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Fn(function) if function.sig.ident == "fetch" => Some(function),
                _ => None,
            })
            .expect("public fetch handler");
        let body = tokens(&public_fetch.block);
        assert!(body.contains("routes :: decide_public_route"));
        assert!(body.contains("routes :: decide_public_fetch"));
        assert!(body.contains("play_fetch"));
        assert!(body.contains("forward_source_callback"));
        assert!(body.contains("finish_worker_request"));
        let event_attribute: syn::Attribute = syn::parse_quote!(#[event(fetch)]);
        assert_eq!(
            non_doc_attributes(&public_fetch.attrs),
            vec![tokens(&event_attribute)],
            "public fetch must have exactly its Worker event binding and no cfg/other attributes"
        );

        let callback = parsed
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Fn(function) if function.sig.ident == "forward_source_callback" => {
                    Some(function)
                }
                _ => None,
            })
            .expect("public callback relay");
        let body = tokens(&callback.block);
        for required in [
            "source_callback :: signed_headers",
            "source_callback :: append_chunk",
            "source_callback :: reply_status",
            r#""https://nntune-api{}" , routes :: SOURCE_CALLBACK_PATH"#,
            "with_redirect (RequestRedirect :: Manual)",
            "api_service (env)",
        ] {
            assert!(
                body.contains(required),
                "callback relay must use {required}"
            );
        }

        let durable_object_fetch = parsed
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Impl(implementation)
                    if implementation.trait_.as_ref().is_some_and(|(path, _)| {
                        path.segments
                            .last()
                            .is_some_and(|s| s.ident == "DurableObject")
                    }) =>
                {
                    implementation.items.iter().find_map(|item| match item {
                        syn::ImplItem::Fn(function) if function.sig.ident == "fetch" => {
                            Some(function)
                        }
                        _ => None,
                    })
                }
                _ => None,
            })
            .expect("NntpPool Durable Object fetch handler");
        assert!(
            non_doc_attributes(&durable_object_fetch.attrs).is_empty(),
            "Durable Object fetch handler must not carry cfg/other attributes"
        );
        let expected_durable_object_fetch = syn::parse_str::<syn::ImplItemFn>(
            "async fn fetch(&self, mut req: Request) -> Result<Response> {\n                let has_owner_name = self.state.id().name().is_some();\n                match routes::decide_pool_action(&req.inner().method(), &req.path(), has_owner_name) {\n                    PoolAction::Respond(ProbeDecision::NotFound) => Response::error(ProbeDecision::NotFound.body(), ProbeDecision::NotFound.status(),),\n                    PoolAction::Respond(decision) => respond(route_reply(decision)),\n                    PoolAction::RunProbe => respond(self.probe(&mut req).await),\n                    PoolAction::RunBody => respond_body(self.body(&mut req).await),\n                    PoolAction::RunDelivered => respond(self.delivered(&mut req).await),\n                }\n            }",
        )
        .expect("parse expected Durable Object handler");
        assert_eq!(
            tokens(&durable_object_fetch.sig),
            tokens(&expected_durable_object_fetch.sig)
        );
        assert_eq!(
            tokens(&durable_object_fetch.block),
            tokens(&expected_durable_object_fetch.block),
            "Durable Object fetch must keep each decision on its intended response path"
        );

        let durable_object = parsed
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Struct(item) if item.ident == "NntpPool" => Some(item),
                _ => None,
            })
            .expect("NntpPool Durable Object");
        // `alarm` = the core (fetch) binding plus the alarm handler
        // the meter sink's flush loop runs on (meter_sink module).
        let alarm_attribute: syn::Attribute = syn::parse_quote!(#[durable_object(alarm)]);
        assert_eq!(
            non_doc_attributes(&durable_object.attrs),
            vec![tokens(&alarm_attribute)],
            "NntpPool must have exactly its Durable Object alarm binding"
        );

        let route_reply = parsed
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Fn(function) if function.sig.ident == "route_reply" => Some(function),
                _ => None,
            })
            .expect("route_reply function");
        assert!(
            non_doc_attributes(&route_reply.attrs).is_empty(),
            "route_reply must not carry cfg/other attributes"
        );
        let expected_route_reply = syn::parse_str::<syn::ItemFn>(
            "fn route_reply(decision: ProbeDecision) -> ProbeReply {\n                ProbeReply {\n                    status: decision.status(),\n                    body: decision.body().to_string(),\n                    retry_after_secs: None,\n                }\n            }",
        )
        .expect("parse expected route_reply");
        assert_eq!(tokens(&route_reply.sig), tokens(&expected_route_reply.sig));
        assert_eq!(
            tokens(&route_reply.block),
            tokens(&expected_route_reply.block),
            "route_reply must preserve portable status and body"
        );

        let respond = parsed
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Fn(function) if function.sig.ident == "respond" => Some(function),
                _ => None,
            })
            .expect("respond function");
        assert!(
            non_doc_attributes(&respond.attrs).is_empty(),
            "respond must not carry cfg/other attributes"
        );
        let expected_respond = syn::parse_str::<syn::ItemFn>(
            "fn respond(reply: ProbeReply) -> Result<Response> {\n                let headers = Headers::new();\n                headers.set(\"content-type\", \"application/json\")?;\n                if let Some(secs) = reply.retry_after_secs {\n                    headers.set(\"retry-after\", &secs.to_string())?;\n                }\n                Ok(Response::ok(reply.body)?\n                    .with_status(reply.status)\n                    .with_headers(headers))\n            }",
        )
        .expect("parse expected respond");
        assert_eq!(tokens(&respond.sig), tokens(&expected_respond.sig));
        assert_eq!(
            tokens(&respond.block),
            tokens(&expected_respond.block),
            "respond must preserve its reply status and retry metadata"
        );
    }

    #[test]
    fn do_class_name_matches_wrangler_and_runtime() {
        // The fetch entry, the DO binding, and the SQLite migration must all
        // name the same class: the adapter struct, `wrangler.toml`, and this
        // constant drift together or this test fails.
        assert_eq!(DO_CLASS_NAME, "NntpPool");
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let wrangler =
            std::fs::read_to_string(dir.join("wrangler.toml")).expect("read wrangler.toml");
        assert!(
            has_line(&wrangler, r#"class_name = "NntpPool""#),
            "wrangler.toml must bind class_name \"NntpPool\":\n{wrangler}"
        );
        assert!(
            has_line(&wrangler, r#"new_sqlite_classes = ["NntpPool"]"#),
            "wrangler.toml must migrate \"NntpPool\" as a SQLite class:\n{wrangler}"
        );
        let runtime =
            std::fs::read_to_string(dir.join("src/runtime.rs")).expect("read src/runtime.rs");
        assert!(
            runtime.contains("pub struct NntpPool"),
            "src/runtime.rs must define `pub struct NntpPool`"
        );
    }
}
