use worker::{
    durable_object, event, Context, DurableObject, Env, Headers, Request, Response, Result,
};

use crate::routes::{self, ExtractDecision};

#[event(fetch)]
async fn fetch(_req: Request, _env: Env, _ctx: Context) -> Result<Response> {
    let (status, body) = routes::decide_public_fetch();
    Response::error(body, status)
}

#[durable_object(fetch)]
pub struct YtExtract;

impl DurableObject for YtExtract {
    fn new(_state: worker::State, _env: Env) -> Self {
        Self
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let url = req.url().ok();
        let path = url
            .as_ref()
            .filter(|url| url.query().or(url.fragment()).is_none())
            .map_or("", |url| url.path());
        let decision = routes::decide_extract(req.method().as_ref(), path);
        match decision {
            ExtractDecision::NotFound => Response::error(
                ExtractDecision::NotFound.body(),
                ExtractDecision::NotFound.status(),
            ),
            ExtractDecision::ExtractionUnavailable => respond_unavailable(),
        }
    }
}

fn respond_unavailable() -> Result<Response> {
    let decision = ExtractDecision::ExtractionUnavailable;
    let headers = Headers::new();
    headers.set("content-type", "application/json")?;
    Ok(Response::ok(decision.body())?
        .with_status(decision.status())
        .with_headers(headers))
}
