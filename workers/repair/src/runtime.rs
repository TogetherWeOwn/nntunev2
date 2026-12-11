use std::time::Duration;

use futures_util::StreamExt;
use worker::wasm_bindgen::JsValue;
use worker::{
    console_log, durable_object, event, Bucket, ContainerStartupOptions, Context, Delay,
    DurableObject, Env, Fetcher, FixedLengthStream, Headers, Method, Request, RequestInit,
    Response, ResponseBody, Result as WorkerResult, State,
};

use crate::contract::{
    classify_container_reply, container_repair_body, container_unavailable_fault, in_key,
    ingest_reply_body, manifest_digest, manifest_key, out_key, parse_do_reply, parse_manifest,
    parse_request, plan, push_chunk_capped, repair_unavailable_fault, replay_reply, result_key,
    settle_do_reply, try_run_round, validate_repaired_output_set, ApiFault, ContainerOutcome,
    FileRole, Plan, RepairRequest, RepairStatus, MAX_REQUEST_BYTES, MAX_RESULT_BYTES,
};

pub const DO_BINDING: &str = "REPAIR_JOBS";
pub const SCRATCH_BINDING: &str = "INGEST_SCRATCH";
const CONTAINER_PORT: u16 = 8080;
const HEALTH_ATTEMPTS: u32 = 60;
const CONTAINER_FETCH_DEADLINE_MS: u64 = 10_000;
const CONTAINER_REPAIR_DEADLINE_MS: u64 = 150_000;
const DO_REPAIR_DEADLINE_MS: u64 = 600_000;

fn json_response(status: u16, body: Vec<u8>) -> WorkerResult<Response> {
    let headers = Headers::new();
    let _ = headers.set("content-type", "application/json");
    Ok(Response::from_bytes(body)?
        .with_status(status)
        .with_headers(headers))
}

fn fault_response(fault: &ApiFault) -> WorkerResult<Response> {
    json_response(
        fault.status,
        serde_json::to_vec(&serde_json::json!({"error": fault.code})).unwrap_or_default(),
    )
}

async fn read_capped(req: &mut Request, cap: usize) -> Result<Vec<u8>, ApiFault> {
    let mut stream = req
        .stream()
        .map_err(|_| ApiFault::new(400, "invalid_request"))?;
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| ApiFault::new(400, "invalid_request"))?;
        if !push_chunk_capped(&mut body, &chunk, cap) {
            return Err(ApiFault::new(413, "payload_too_large"));
        }
    }
    Ok(body)
}

/// Read a response body with a hard cap (streamed, never unbounded).
/// Each chunk goes through `push_chunk_capped`, so the chunk that
/// would cross the cap aborts the read with the accumulated body
/// untouched: at most `cap` bytes are ever materialised and the
/// excess is never retained. A bodyless response (`ResponseBody::Empty`,
/// e.g. a bare 200 from `/health`) reads as empty — the same value the
/// previous whole-body `bytes()` path returned for it, since `stream()`
/// rejects non-stream bodies. An already-materialised
/// (`ResponseBody::Body`) reply is length-checked before cloning, so it
/// never buffers past the cap either. Callers map the unit error to
/// their own fault.
async fn read_response_capped(response: &mut Response, cap: usize) -> Result<Vec<u8>, ()> {
    match response.body() {
        ResponseBody::Empty => return Ok(Vec::new()),
        ResponseBody::Body(body) if body.len() > cap => return Err(()),
        ResponseBody::Body(body) => return Ok(body.clone()),
        ResponseBody::Stream(_) => {}
    }
    let mut stream = response.stream().map_err(|_| ())?;
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| ())?;
        if !push_chunk_capped(&mut body, &chunk, cap) {
            return Err(());
        }
    }
    Ok(body)
}

#[event(fetch)]
async fn fetch(mut req: Request, env: Env, _ctx: Context) -> WorkerResult<Response> {
    if req.method() != Method::Post || req.path() != "/repair" {
        return fault_response(&ApiFault::new(404, "not_found"));
    }
    let body = match read_capped(&mut req, MAX_REQUEST_BYTES).await {
        Ok(body) => body,
        Err(fault) => return fault_response(&fault),
    };
    let parsed = match parse_request(&body) {
        Ok(parsed) => parsed,
        Err(fault) => return fault_response(&fault),
    };
    let stub = match env
        .durable_object(DO_BINDING)
        .and_then(|ns| ns.id_from_name(&parsed.job_id)?.get_stub())
    {
        Ok(stub) => stub,
        Err(_) => {
            console_log!("repair DO unavailable");
            return fault_response(&repair_unavailable_fault());
        }
    };
    let headers = Headers::new();
    let _ = headers.set("content-type", "application/json");
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(JsValue::from_str(&String::from_utf8_lossy(&body))));
    let request = match Request::new_with_init("https://repair-do/repair", &init) {
        Ok(request) => request,
        Err(_) => return fault_response(&repair_unavailable_fault()),
    };
    // The settlement polls (registers) Delay before dispatching the lazy
    // fetch and owns it through body completion, releasing it on every exit.
    let deadline = Box::pin(Delay::from(Duration::from_millis(DO_REPAIR_DEADLINE_MS)));
    let fetch = Box::pin(async {
        let mut response = stub.fetch_with_request(request).await.map_err(|_| {
            console_log!("repair DO call failed job={}", parsed.job_id);
        })?;
        let status = response.status_code();
        let stream = match response.body() {
            ResponseBody::Empty | ResponseBody::Body(_) => {
                let read = read_response_capped(&mut response, MAX_RESULT_BYTES);
                let body = read.await?;
                futures_util::stream::iter([Ok(body)]).boxed_local()
            }
            ResponseBody::Stream(_) => response
                .stream()
                .map_err(|_| ())?
                .map(|chunk| chunk.map_err(|_| ()))
                .boxed_local(),
        };
        Ok((status, stream))
    });
    match settle_do_reply(fetch, deadline)
        .await
        .and_then(|(status, bytes)| parse_do_reply(status, &bytes))
    {
        Ok(reply) => json_response(200, serde_json::to_vec(&reply).unwrap_or_default()),
        Err(fault) => fault_response(&fault),
    }
}

#[durable_object(fetch)]
pub struct RepairContainer {
    state: State,
    env: Env,
    round_lock: futures_util::lock::Mutex<()>,
}

impl DurableObject for RepairContainer {
    fn new(state: State, env: Env) -> Self {
        Self {
            state,
            env,
            round_lock: futures_util::lock::Mutex::new(()),
        }
    }

    async fn fetch(&self, mut req: Request) -> WorkerResult<Response> {
        if req.method() != Method::Post || req.path() != "/repair" {
            return fault_response(&ApiFault::new(404, "not_found"));
        }
        let body = match read_capped(&mut req, MAX_REQUEST_BYTES).await {
            Ok(body) => body,
            Err(fault) => return fault_response(&fault),
        };
        let parsed = match parse_request(&body) {
            Ok(parsed) => parsed,
            Err(fault) => return fault_response(&fault),
        };
        if self.state.id().name().as_deref() != Some(parsed.job_id.as_str()) {
            return fault_response(&ApiFault::invalid());
        }
        match try_run_round(&self.round_lock, self.run(&parsed)).await {
            Ok(result_body) => json_response(200, result_body),
            Err(fault) => fault_response(&fault),
        }
    }
}

impl RepairContainer {
    async fn run(&self, req: &RepairRequest) -> Result<Vec<u8>, ApiFault> {
        let bucket = self
            .env
            .bucket(SCRATCH_BINDING)
            .map_err(|_| ApiFault::new(503, "scratch_unavailable"))?;
        let prefix = &req.scratch_prefix;

        let manifest_bytes = read_object_capped(
            &bucket,
            &manifest_key(prefix),
            crate::contract::MAX_MANIFEST_BYTES,
            ApiFault::new(413, "payload_too_large"),
        )
        .await?
        .ok_or_else(|| ApiFault::new(404, "scratch_missing"))?;
        let manifest = parse_manifest(&manifest_bytes)?;
        let digest = manifest_digest(&manifest);
        let existing = read_object_capped(
            &bucket,
            &result_key(prefix),
            MAX_RESULT_BYTES,
            ApiFault::new(500, "repair_unavailable"),
        )
        .await?;
        let stale_generation = match plan(req, existing.as_deref(), &digest)? {
            Plan::AlreadyDone(result) => return replay_reply(&manifest, &result),
            Plan::Rerun => true,
            Plan::Run => false,
        };

        let container = self.container_port().await?;
        if stale_generation {
            let cleanup =
                serde_json::to_vec(&serde_json::json!({"job_id": req.job_id, "round": req.round}))
                    .unwrap_or_default();
            let (status, _) =
                container_json(&container, Method::Post, "/cleanup", Some(cleanup)).await?;
            if status != 200 {
                return Err(ApiFault::new(502, "container_unavailable"));
            }
            bucket
                .delete(result_key(prefix))
                .await
                .map_err(|_| ApiFault::new(503, "scratch_unavailable"))?;
        }

        for file in &manifest.files {
            if file.role == FileRole::Data && file.size == 0 {
                continue;
            }
            self.stage_input(&bucket, &container, req, file).await?;
        }

        let body = serde_json::to_vec(&container_repair_body(req, &manifest))
            .map_err(|_| ApiFault::new(500, "repair_unavailable"))?;
        let (status, reply) =
            container_json(&container, Method::Post, "/repair", Some(body)).await?;
        let mut result = match classify_container_reply(status, &reply) {
            ContainerOutcome::Done(result) => result,
            ContainerOutcome::Forward(status, code) => {
                return Err(ApiFault::new(status, code));
            }
        };
        result.manifest_digest = digest;

        if result.status == RepairStatus::Repaired {
            validate_repaired_output_set(&manifest, &result)?;
            for output in &result.files {
                self.fetch_output(&bucket, &container, req, output).await?;
            }
        }

        let result_body =
            serde_json::to_vec(&result).map_err(|_| ApiFault::new(500, "repair_unavailable"))?;
        bucket
            .put(result_key(prefix), result_body)
            .execute()
            .await
            .map_err(|_| ApiFault::new(503, "scratch_unavailable"))?;
        let reply_body = ingest_reply_body(&result);

        let cleanup =
            serde_json::to_vec(&serde_json::json!({"job_id": req.job_id, "round": req.round}))
                .unwrap_or_default();
        if container_json(&container, Method::Post, "/cleanup", Some(cleanup))
            .await
            .is_err()
        {
            console_log!("repair cleanup failed job={}", req.job_id);
        }
        console_log!(
            "repair done job={} round={} status={}",
            req.job_id,
            req.round,
            result.status.as_str()
        );
        Ok(reply_body)
    }

    async fn container_port(&self) -> Result<Fetcher, ApiFault> {
        let container = self
            .state
            .container()
            .ok_or_else(|| ApiFault::new(502, "container_unavailable"))?;
        if !container.running() {
            let mut options = ContainerStartupOptions::new();
            options.enable_internet(false);
            container
                .start(Some(options))
                .map_err(|_| ApiFault::new(502, "container_unavailable"))?;
        }
        let port = container
            .get_tcp_port(CONTAINER_PORT)
            .map_err(|_| ApiFault::new(502, "container_unavailable"))?;
        for _ in 0..HEALTH_ATTEMPTS {
            if let Ok((200, _)) = container_json(&port, Method::Get, "/health", None).await {
                return Ok(port);
            }
            Delay::from(Duration::from_millis(500)).await;
        }
        Err(ApiFault::new(502, "container_unavailable"))
    }

    async fn stage_input(
        &self,
        bucket: &Bucket,
        container: &Fetcher,
        req: &RepairRequest,
        file: &crate::contract::ScratchFile,
    ) -> Result<(), ApiFault> {
        let object = bucket
            .get(in_key(&req.scratch_prefix, &file.key))
            .execute()
            .await
            .map_err(|_| ApiFault::new(503, "scratch_unavailable"))?
            .ok_or_else(|| ApiFault::new(404, "scratch_missing"))?;
        if object.size() != file.size {
            return Err(ApiFault::new(400, "scratch_input_mismatch"));
        }
        let body = object
            .body()
            .ok_or_else(|| ApiFault::new(404, "scratch_missing"))?
            .response_body()
            .map_err(|_| ApiFault::new(503, "scratch_unavailable"))?;
        let stream = match body {
            ResponseBody::Stream(stream) => stream,
            _ => return Err(ApiFault::new(503, "scratch_unavailable")),
        };
        let headers = Headers::new();
        let _ = headers.set("content-length", &file.size.to_string());
        let mut init = RequestInit::new();
        init.with_method(Method::Put)
            .with_headers(headers)
            .with_body(Some(JsValue::from(stream)));
        let url = format!(
            "http://container/jobs/{}/r{}/in/{}",
            req.job_id, req.round, file.key
        );
        let request = Request::new_with_init(&url, &init)
            .map_err(|_| ApiFault::new(502, "container_unavailable"))?;
        // One cancellable deadline spans the upload headers plus the
        // Container's reply headers, armed before the fetch is issued so
        // slow headers count against the same budget as a stalled upload
        // (same shape as the ingest pool-stub deadline). The upload rides
        // inside `fetch_request`: the Container only answers 201 after
        // reading and storing the streamed R2 body, so the total scales
        // with `file.size` atop the 10 s base (~1 MB/s floor) instead of
        // expiring a large healthy transfer mid-upload; retries still
        // restart from byte 0 but no longer hit the same wall. `Delay`
        // only registers its timer on first poll, so racing both futures
        // below polls (arms) the deadline from the start. Dropping the
        // pinned `Delay` releases its timer, and every return below drops
        // it: expiry, transport failure, and success all release the timer.
        let budget_ms = CONTAINER_FETCH_DEADLINE_MS.saturating_add(file.size.saturating_div(1024));
        let mut deadline = Box::pin(Delay::from(Duration::from_millis(budget_ms)));
        let mut fetch = Box::pin(container.fetch_request(request));
        let response = std::future::poll_fn(|cx| {
            use std::task::Poll;
            if std::future::Future::poll(deadline.as_mut(), cx).is_ready() {
                return Poll::Ready(None);
            }
            match std::future::Future::poll(fetch.as_mut(), cx) {
                Poll::Ready(response) => Poll::Ready(Some(response)),
                Poll::Pending => Poll::Pending,
            }
        })
        .await;
        let response = match response {
            Some(Ok(response)) => response,
            Some(Err(_)) | None => return Err(ApiFault::new(502, "container_unavailable")),
        };
        let status = response.status_code();
        drop(deadline);
        if let ResponseBody::Stream(stream) = response.body() {
            let _ = stream.cancel();
        }
        match status {
            201 => Ok(()),
            400 | 413 => Err(ApiFault::new(status, "scratch_input_mismatch")),
            _ => Err(ApiFault::new(502, "container_unavailable")),
        }
    }

    /// Stream one repaired output from the Container into R2 under a
    /// fixed-length stream, so a size lie fails the put instead of
    /// persisting a truncated file.
    async fn fetch_output(
        &self,
        bucket: &Bucket,
        container: &Fetcher,
        req: &RepairRequest,
        output: &crate::contract::OutputFile,
    ) -> Result<(), ApiFault> {
        let url = format!(
            "http://container/jobs/{}/r{}/out/{}",
            req.job_id, req.round, output.key
        );
        let budget_ms =
            CONTAINER_FETCH_DEADLINE_MS.saturating_add(output.size.saturating_div(1024));
        let mut deadline = Box::pin(Delay::from(Duration::from_millis(budget_ms)));
        let mut fetch = Box::pin(container.fetch(url, None));
        let response = std::future::poll_fn(|cx| {
            use std::task::Poll;
            if std::future::Future::poll(deadline.as_mut(), cx).is_ready() {
                return Poll::Ready(None);
            }
            match std::future::Future::poll(fetch.as_mut(), cx) {
                Poll::Ready(response) => Poll::Ready(Some(response)),
                Poll::Pending => Poll::Pending,
            }
        })
        .await;
        let mut response = match response {
            Some(Ok(response)) => response,
            Some(Err(_)) | None => return Err(ApiFault::new(502, "container_unavailable")),
        };
        if response.status_code() != 200 {
            return Err(ApiFault::new(502, "container_unavailable"));
        }
        let stream = response
            .stream()
            .map_err(|_| ApiFault::new(502, "container_unavailable"))?;
        let mut put = Box::pin(
            bucket
                .put(
                    out_key(&req.scratch_prefix, &output.key),
                    FixedLengthStream::wrap(stream, output.size),
                )
                .execute(),
        );
        let stored = std::future::poll_fn(|cx| {
            use std::task::Poll;
            if std::future::Future::poll(deadline.as_mut(), cx).is_ready() {
                return Poll::Ready(None);
            }
            match std::future::Future::poll(put.as_mut(), cx) {
                Poll::Ready(stored) => Poll::Ready(Some(stored)),
                Poll::Pending => Poll::Pending,
            }
        })
        .await;
        drop(deadline);
        match stored {
            Some(Ok(_)) => Ok(()),
            Some(Err(_)) => Err(ApiFault::new(503, "scratch_unavailable")),
            None => Err(ApiFault::new(502, "container_unavailable")),
        }
    }
}

async fn container_json(
    port: &Fetcher,
    method: Method,
    path: &str,
    body: Option<Vec<u8>>,
) -> Result<(u16, Vec<u8>), ApiFault> {
    let headers = Headers::new();
    let _ = headers.set("content-type", "application/json");
    let mut init = RequestInit::new();
    init.with_method(method).with_headers(headers);
    if let Some(body) = body {
        init.with_body(Some(JsValue::from_str(&String::from_utf8_lossy(&body))));
    }
    let request = Request::new_with_init(&format!("http://container{path}"), &init)
        .map_err(|_| container_unavailable_fault())?;
    let budget_ms = if path == "/repair" {
        CONTAINER_REPAIR_DEADLINE_MS
    } else {
        CONTAINER_FETCH_DEADLINE_MS
    };
    let mut deadline = Box::pin(Delay::from(Duration::from_millis(budget_ms)));
    let mut fetch = Box::pin(port.fetch_request(request));
    let response = std::future::poll_fn(|cx| {
        use std::task::Poll;
        if std::future::Future::poll(deadline.as_mut(), cx).is_ready() {
            return Poll::Ready(None);
        }
        match std::future::Future::poll(fetch.as_mut(), cx) {
            Poll::Ready(response) => Poll::Ready(Some(response)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await;
    let mut response = match response {
        Some(Ok(response)) => response,
        Some(Err(_)) | None => return Err(ApiFault::new(502, "container_unavailable")),
    };
    let status = response.status_code();
    let mut read = Box::pin(read_response_capped(&mut response, MAX_RESULT_BYTES));
    let bytes = std::future::poll_fn(|cx| {
        use std::task::Poll;
        if std::future::Future::poll(deadline.as_mut(), cx).is_ready() {
            return Poll::Ready(None);
        }
        match std::future::Future::poll(read.as_mut(), cx) {
            Poll::Ready(bytes) => Poll::Ready(Some(bytes)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await;
    drop(deadline);
    let bytes = match bytes {
        Some(Ok(bytes)) => bytes,
        Some(Err(_)) | None => return Err(ApiFault::new(502, "container_unavailable")),
    };
    Ok((status, bytes))
}

async fn read_object_capped(
    bucket: &Bucket,
    key: &str,
    cap: usize,
    too_large: ApiFault,
) -> Result<Option<Vec<u8>>, ApiFault> {
    let object = bucket
        .get(key)
        .execute()
        .await
        .map_err(|_| ApiFault::new(503, "scratch_unavailable"))?;
    let Some(object) = object else {
        return Ok(None);
    };
    if object.size() > cap as u64 {
        return Err(too_large);
    }
    let unavailable = || ApiFault::new(503, "scratch_unavailable");
    let mut stream = object
        .body()
        .ok_or_else(unavailable)?
        .stream()
        .map_err(|_| unavailable())?;
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        if !push_chunk_capped(&mut body, &chunk.map_err(|_| unavailable())?, cap) {
            return Err(too_large);
        }
    }
    if body.len() as u64 != object.size() {
        return Err(unavailable());
    }
    Ok(Some(body))
}
