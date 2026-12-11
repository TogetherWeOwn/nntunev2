pub const DO_CLASS_NAME: &str = "YtExtract";

pub const EXTRACT_METHOD: &str = "POST";
pub const EXTRACT_PATH: &str = "/extract";

pub const PUBLIC_FETCH_STATUS: u16 = 404;
pub const PUBLIC_FETCH_BODY: &str = "not found";

pub const NOT_FOUND_STATUS: u16 = 404;
pub const NOT_FOUND_BODY: &str = "not found";
pub const EXTRACTION_UNAVAILABLE_STATUS: u16 = 503;
pub const EXTRACTION_UNAVAILABLE_BODY: &str = r#"{"error":"extraction_unavailable"}"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractDecision {
    NotFound,
    ExtractionUnavailable,
}

impl ExtractDecision {
    pub fn status(self) -> u16 {
        match self {
            ExtractDecision::NotFound => NOT_FOUND_STATUS,
            ExtractDecision::ExtractionUnavailable => EXTRACTION_UNAVAILABLE_STATUS,
        }
    }

    pub fn body(self) -> &'static str {
        match self {
            ExtractDecision::NotFound => NOT_FOUND_BODY,
            ExtractDecision::ExtractionUnavailable => EXTRACTION_UNAVAILABLE_BODY,
        }
    }
}

pub fn decide_extract(method: &str, path: &str) -> ExtractDecision {
    if method != EXTRACT_METHOD || path != EXTRACT_PATH {
        return ExtractDecision::NotFound;
    }
    ExtractDecision::ExtractionUnavailable
}

pub fn decide_public_fetch() -> (u16, &'static str) {
    (PUBLIC_FETCH_STATUS, PUBLIC_FETCH_BODY)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn non_doc_attributes(attrs: &[syn::Attribute]) -> Vec<String> {
        attrs
            .iter()
            .filter(|attribute| !attribute.path().is_ident("doc"))
            .map(tokens)
            .collect()
    }

    fn tokens<T: quote::ToTokens>(value: &T) -> String {
        value.to_token_stream().to_string()
    }

    #[test]
    fn public_fetch_stays_not_found() {
        assert_eq!(decide_public_fetch(), (404, "not found"));
    }

    #[test]
    fn wasm_adapter_renders_portable_statuses() {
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
        let expected_public_fetch = syn::parse_str::<syn::ItemFn>(
            "async fn fetch(_req: Request, _env: Env, _ctx: Context) -> Result<Response> {\n                let (status, body) = routes::decide_public_fetch();\n                Response::error(body, status)\n            }",
        )
        .expect("parse expected public fetch handler");
        assert_eq!(
            tokens(&public_fetch.sig),
            tokens(&expected_public_fetch.sig)
        );
        assert_eq!(
            tokens(&public_fetch.block),
            tokens(&expected_public_fetch.block)
        );
        let event_attribute: syn::Attribute = syn::parse_quote!(#[event(fetch)]);
        assert_eq!(
            non_doc_attributes(&public_fetch.attrs),
            vec![tokens(&event_attribute)],
            "public fetch must have exactly its Worker event binding and no cfg/other attributes"
        );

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
            .expect("YtExtract Durable Object fetch handler");
        assert!(
            non_doc_attributes(&durable_object_fetch.attrs).is_empty(),
            "Durable Object fetch handler must not carry cfg/other attributes"
        );
        let expected_durable_object_fetch = syn::parse_str::<syn::ImplItemFn>(
            "async fn fetch(&self, req: Request) -> Result<Response> {\n                let url = req.url().ok();\n                let path = url.as_ref().filter(|url| url.query().or(url.fragment()).is_none()).map_or(\"\", |url| url.path());\n                let decision = routes::decide_extract(req.method().as_ref(), path);\n                match decision {\n                    ExtractDecision::NotFound => Response::error(ExtractDecision::NotFound.body(), ExtractDecision::NotFound.status(),),\n                    ExtractDecision::ExtractionUnavailable => respond_unavailable(),\n                }\n            }",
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
                syn::Item::Struct(item) if item.ident == "YtExtract" => Some(item),
                _ => None,
            })
            .expect("YtExtract Durable Object");
        let fetch_attribute: syn::Attribute = syn::parse_quote!(#[durable_object(fetch)]);
        assert_eq!(
            non_doc_attributes(&durable_object.attrs),
            vec![tokens(&fetch_attribute)],
            "YtExtract must have exactly its Durable Object fetch binding"
        );

        let respond_unavailable = parsed
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Fn(function) if function.sig.ident == "respond_unavailable" => {
                    Some(function)
                }
                _ => None,
            })
            .expect("respond_unavailable function");
        assert!(
            non_doc_attributes(&respond_unavailable.attrs).is_empty(),
            "respond_unavailable must not carry cfg/other attributes"
        );
        let expected_respond_unavailable = syn::parse_str::<syn::ItemFn>(
            "fn respond_unavailable() -> Result<Response> {\n                let decision = ExtractDecision::ExtractionUnavailable;\n                let headers = Headers::new();\n                headers.set(\"content-type\", \"application/json\")?;\n                Ok(Response::ok(decision.body())?\n                    .with_status(decision.status())\n                    .with_headers(headers))\n            }",
        )
        .expect("parse expected respond_unavailable");
        assert_eq!(
            tokens(&respond_unavailable.sig),
            tokens(&expected_respond_unavailable.sig)
        );
        assert_eq!(
            tokens(&respond_unavailable.block),
            tokens(&expected_respond_unavailable.block),
            "respond_unavailable must preserve the portable 503 status"
        );
    }
}
