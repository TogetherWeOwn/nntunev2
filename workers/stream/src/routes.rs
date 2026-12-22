use std::{
    future::{poll_fn, Future},
    pin::pin,
    task::Poll,
};

pub const DO_CLASS_NAME: &str = "NntpPool";

pub const PROBE_METHOD: &str = "POST";
pub const PROBE_PATH: &str = "/probe";
pub const BODY_PATH: &str = "/body";
pub const DELIVERED_PATH: &str = "/delivered";
pub const ADMIT_PATH: &str = "/admit";
pub const PLAY_OPEN_PATH: &str = "/play-open";
pub const PIECE_PATH: &str = "/piece";

pub const PLAY_METHOD: &str = "GET";
pub const PLAY_PATH_PREFIX: &str = "/play/";
pub const SOURCE_CALLBACK_PATH: &str = "/v1/internal/request-fulfilment/source-callback";
pub const INTERNAL_PLAY_OPEN_PATH: &str = nntune_core::playback_custody::PLAY_OPEN_PATH;
pub const PIECE_PATH_PREFIX: &str = "/piece/";

pub const PUBLIC_FETCH_STATUS: u16 = 404;
pub const PUBLIC_FETCH_BODY: &str = "not found";

pub const NOT_FOUND_STATUS: u16 = 404;
pub const NOT_FOUND_BODY: &str = "not found";
pub const OWNER_MISSING_STATUS: u16 = 400;
pub const OWNER_MISSING_BODY: &str = r#"{"error":"bad_request"}"#;
pub const PROVIDER_UNAVAILABLE_STATUS: u16 = 503;
pub const PROVIDER_UNAVAILABLE_BODY: &str = r#"{"error":"provider_unavailable"}"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeAction {
    Respond(ProbeDecision),
    RunProbe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeDecision {
    NotFound,
    OwnerMissing,
    ProviderUnavailable,
}

impl ProbeDecision {
    pub fn status(self) -> u16 {
        match self {
            ProbeDecision::NotFound => NOT_FOUND_STATUS,
            ProbeDecision::OwnerMissing => OWNER_MISSING_STATUS,
            ProbeDecision::ProviderUnavailable => PROVIDER_UNAVAILABLE_STATUS,
        }
    }

    pub fn body(self) -> &'static str {
        match self {
            ProbeDecision::NotFound => NOT_FOUND_BODY,
            ProbeDecision::OwnerMissing => OWNER_MISSING_BODY,
            ProbeDecision::ProviderUnavailable => PROVIDER_UNAVAILABLE_BODY,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolAction {
    Respond(ProbeDecision),
    RunProbe,
    RunBody,
    RunDelivered,
    RunAdmit,
    RunPlayOpen,
    RunPiece,
}

pub fn decide_pool_action(method: &str, path: &str, has_owner_name: bool) -> PoolAction {
    if method != PROBE_METHOD
        || !matches!(
            path,
            PROBE_PATH | BODY_PATH | DELIVERED_PATH | ADMIT_PATH | PLAY_OPEN_PATH | PIECE_PATH
        )
    {
        return PoolAction::Respond(ProbeDecision::NotFound);
    }
    if !has_owner_name {
        return PoolAction::Respond(ProbeDecision::OwnerMissing);
    }
    match path {
        BODY_PATH => PoolAction::RunBody,
        DELIVERED_PATH => PoolAction::RunDelivered,
        ADMIT_PATH => PoolAction::RunAdmit,
        PLAY_OPEN_PATH => PoolAction::RunPlayOpen,
        PIECE_PATH => PoolAction::RunPiece,
        _ => PoolAction::RunProbe,
    }
}

pub fn decide_probe_action(method: &str, path: &str, has_owner_name: bool) -> ProbeAction {
    match decide_probe(method, path, has_owner_name) {
        ProbeDecision::NotFound => ProbeAction::Respond(ProbeDecision::NotFound),
        ProbeDecision::OwnerMissing => ProbeAction::Respond(ProbeDecision::OwnerMissing),
        ProbeDecision::ProviderUnavailable => ProbeAction::RunProbe,
    }
}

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

pub fn decide_probe(method: &str, path: &str, has_owner_name: bool) -> ProbeDecision {
    if method != PROBE_METHOD || path != PROBE_PATH {
        return ProbeDecision::NotFound;
    }
    if !has_owner_name {
        return ProbeDecision::OwnerMissing;
    }
    ProbeDecision::ProviderUnavailable
}

pub fn decide_public_fetch() -> (u16, &'static str) {
    (PUBLIC_FETCH_STATUS, PUBLIC_FETCH_BODY)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicRoute {
    Play { track_id: String },
    SourceCallback,
    PlayOpen,
    Piece { track_id: String, n: u32 },
    NotFound,
}

pub fn parse_play_path(path: &str) -> Option<String> {
    let track_id = path.strip_prefix(PLAY_PATH_PREFIX)?;
    crate::meter::is_valid_key_field(track_id, 512).then(|| track_id.to_string())
}

pub fn parse_piece_path(path: &str) -> Option<(String, u32)> {
    let (track_id, n) = path.strip_prefix(PIECE_PATH_PREFIX)?.split_once('/')?;
    let plain = (1..=6).contains(&n.len())
        && n.bytes().all(|b| b.is_ascii_digit())
        && (n == "0" || !n.starts_with('0'));
    if !plain || !crate::meter::is_valid_key_field(track_id, 512) {
        return None;
    }
    Some((track_id.to_string(), n.parse().ok()?))
}

pub fn decide_public_route(method: &str, path: &str, internal: bool) -> PublicRoute {
    if method == "POST" && path == SOURCE_CALLBACK_PATH {
        return PublicRoute::SourceCallback;
    }
    if internal && method == "POST" && path == INTERNAL_PLAY_OPEN_PATH {
        return PublicRoute::PlayOpen;
    }
    if internal && method == PLAY_METHOD {
        if let Some((track_id, n)) = parse_piece_path(path) {
            return PublicRoute::Piece { track_id, n };
        }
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
        upstream
            .filter(|status| matches!(status, 204 | 400 | 401 | 404))
            .unwrap_or(503)
    }
}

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
    fn public_callback_route_requires_exact_post_path() {
        assert_eq!(
            decide_public_route("POST", SOURCE_CALLBACK_PATH, false),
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
            assert_eq!(
                decide_public_route(method, path, false),
                PublicRoute::NotFound
            );
        }
    }

    #[test]
    fn play_open_and_pieces_answer_only_the_internal_host_with_exact_shapes() {
        let piece = PublicRoute::Piece {
            track_id: "track-9".into(),
            n: 12,
        };
        assert_eq!(
            decide_public_route("POST", INTERNAL_PLAY_OPEN_PATH, true),
            PublicRoute::PlayOpen
        );
        assert_eq!(decide_public_route("GET", "/piece/track-9/12", true), piece);
        for (method, path, internal) in [
            ("POST", INTERNAL_PLAY_OPEN_PATH, false),
            ("GET", INTERNAL_PLAY_OPEN_PATH, true),
            ("GET", "/piece/track-9/12", false),
            ("POST", "/piece/track-9/12", true),
            ("GET", "/piece/track-9/012", true),
            ("GET", "/piece/track-9/1234567", true),
            ("GET", "/piece/track-9/-1", true),
            ("GET", "/piece/track-9/4294967296", true),
            ("GET", "/piece/track-9", true),
            ("GET", "/piece//1", true),
            ("GET", "/piece/a/b/1", true),
            ("GET", "/piece/track-9/1/", true),
        ] {
            assert_eq!(
                decide_public_route(method, path, internal),
                PublicRoute::NotFound,
                "{method} {path} internal={internal}"
            );
        }
        assert_eq!(
            parse_piece_path("/piece/t/0"),
            Some(("t".to_string(), 0)),
            "piece zero is plain"
        );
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
    fn probe_with_owner_fails_closed_with_retryable_provider_unavailable() {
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
        assert!(body.contains("PublicRoute :: PlayOpen"));
        assert!(body.contains("PublicRoute :: Piece"));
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
            "async fn fetch(&self, mut req: Request) -> Result<Response> {\n                let has_owner_name = self.state.id().name().is_some();\n                match routes::decide_pool_action(&req.inner().method(), &req.path(), has_owner_name) {\n                    PoolAction::Respond(ProbeDecision::NotFound) => Response::error(ProbeDecision::NotFound.body(), ProbeDecision::NotFound.status(),),\n                    PoolAction::Respond(decision) => respond(route_reply(decision)),\n                    PoolAction::RunProbe => respond(self.probe(&mut req).await),\n                    PoolAction::RunBody => respond_body(self.body(&mut req).await),\n                    PoolAction::RunDelivered => respond(self.delivered(&mut req).await),\n                    PoolAction::RunAdmit => respond(self.admit(&mut req).await),\n                    PoolAction::RunPlayOpen => respond(self.play_open(&mut req).await),\n                    PoolAction::RunPiece => respond(self.piece(&mut req).await),\n                }\n            }",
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

    #[test]
    fn play_path_names_only_a_meterable_track() {
        assert_eq!(parse_play_path("/play/track-9_A"), Some("track-9_A".into()));
        let long = format!("/play/{}", "a".repeat(513));
        for path in ["/play/", "/play/a/b", "/play/a%2Fb", "/play/a.flac", &long] {
            assert_eq!(parse_play_path(path), None, "{path}");
        }
    }

    #[test]
    fn meter_glue_records_before_debit_and_keeps_unacked_windows_scheduled() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let runtime = std::fs::read_to_string(dir.join("src/runtime.rs")).expect("read runtime.rs");
        let parsed = syn::parse_file(&runtime).expect("parse runtime.rs");
        let method = |name: &str| {
            parsed
                .items
                .iter()
                .find_map(|item| match item {
                    syn::Item::Impl(block) if tokens(&block.self_ty) == "NntpPool" => {
                        block.items.iter().find_map(|item| match item {
                            syn::ImplItem::Fn(function) if function.sig.ident == name => Some(
                                tokens(&function.block)
                                    .split_whitespace()
                                    .collect::<String>(),
                            ),
                            _ => None,
                        })
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("NntpPool::{name}"))
        };
        let admit = method("admit");
        let record = admit
            .find("self.account_delivered(")
            .expect("admit records");
        let debit = admit.find(".borrow_mut().admit(").expect("admit debits");
        assert!(
            record < debit && admit.contains(".filter(|_|!refused)"),
            "record before debiting, so a retry after busy never charges twice; a refused call records nothing"
        );
        let account = method("account_delivered");
        assert!(
            account.ends_with(".arm_meter_alarm(METER_FLUSH_DELAY_MS).await.map_err(|()|busy)}")
                && method("arm_meter_alarm").contains("Err(_)=>Err(())"),
            "a report is acknowledged only once its flush alarm is known to exist"
        );
        let flush = method("flush_meter");
        assert_eq!(
            flush.matches("return").count()
                - flush.matches("returnself.reschedule_meter_alarm(").count(),
            2,
            "every flush failure keeps its windows pending and re-arms the alarm"
        );
        assert!(
            flush.contains("book.mark_flushed(&sent,&ack.terminal_play_ids())"),
            "only windows the api names terminal leave the book"
        );
    }
}
