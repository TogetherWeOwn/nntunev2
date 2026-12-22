const RUNTIME_RS: &str = include_str!("../src/runtime.rs");

const DEADLINE_CONST: &str = "CONTAINER_FETCH_DEADLINE_MS";
const RACE_TOKENS: [&str; 4] = ["poll_fn", "select!", "future::select", ".select("];

fn strip_comments_and_strings(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied().unwrap_or('\0');
        if c == '/' && next == '/' {
            while i < chars.len() && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
        } else if c == '/' && next == '*' {
            // Block comment (Rust nests these): blank to the match.
            let mut depth = 0usize;
            while i < chars.len() {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    out.extend([' ', ' ']);
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    out.extend([' ', ' ']);
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    out.push(if chars[i] == '\n' { '\n' } else { ' ' });
                    i += 1;
                }
            }
        } else if c == '"' {
            out.push(' ');
            i += 1;
            while i < chars.len() {
                match chars[i] {
                    '\\' => {
                        out.extend([' ', ' ']);
                        i += 2;
                    }
                    '"' => {
                        out.push(' ');
                        i += 1;
                        break;
                    }
                    other => {
                        out.push(if other == '\n' { '\n' } else { ' ' });
                        i += 1;
                    }
                }
            }
        } else if c == '\'' && (next == '\\' || chars.get(i + 2) == Some(&'\'')) {
            out.push(' ');
            i += 1;
            while i < chars.len() {
                match chars[i] {
                    '\\' => {
                        out.extend([' ', ' ']);
                        i += 2;
                    }
                    '\'' => {
                        out.push(' ');
                        i += 1;
                        break;
                    }
                    _ => {
                        out.push(' ');
                        i += 1;
                    }
                }
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out.into_iter().collect()
}

fn code() -> String {
    strip_comments_and_strings(RUNTIME_RS)
}

fn fn_slice<'a>(src: &'a str, start: &str, next: &str) -> &'a str {
    let after = src
        .split_once(start)
        .unwrap_or_else(|| panic!("{start} must exist in runtime.rs"))
        .1;
    after
        .split_once(next)
        .unwrap_or_else(|| panic!("{next} must bound {start} in runtime.rs"))
        .0
}

fn stage_input_code(code: &str) -> &str {
    fn_slice(code, "async fn stage_input", "async fn fetch_output")
}

fn container_json_code(code: &str) -> &str {
    fn_slice(
        code,
        "async fn container_json",
        "async fn read_object_capped",
    )
}

fn fetch_output_code(code: &str) -> &str {
    fn_slice(code, "async fn fetch_output", "async fn container_json")
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fn_defs(code: &str) -> Vec<(String, &str)> {
    let mut starts: Vec<(usize, String)> = Vec::new();
    for (idx, _) in code.match_indices("fn ") {
        let name: String = code[idx + 3..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !name.is_empty() {
            starts.push((idx, name));
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(n, (idx, name))| {
            let end = starts
                .get(n + 1)
                .map(|(next, _)| *next)
                .unwrap_or(code.len());
            (name.clone(), &code[*idx..end])
        })
        .collect()
}

fn deadline_helpers(code: &str) -> Vec<String> {
    fn_defs(code)
        .into_iter()
        .filter(|(_, body)| {
            body.contains(DEADLINE_CONST)
                && body.contains("Delay::from")
                && RACE_TOKENS.iter().any(|t| body.contains(t))
        })
        .map(|(name, _)| name)
        .collect()
}

fn helper_call_positions(slice: &str, code: &str) -> Vec<usize> {
    deadline_helpers(code)
        .iter()
        .flat_map(|name| {
            slice
                .match_indices(&format!("{name}("))
                .map(|(idx, _)| idx)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn site_races_deadline(slice: &str, code: &str) -> bool {
    let inline = slice.contains(DEADLINE_CONST)
        && slice.contains("Delay::from")
        && RACE_TOKENS.iter().any(|t| slice.contains(t));
    inline || !helper_call_positions(slice, code).is_empty()
}

fn armed_before_fetch(slice: &str, code: &str) -> bool {
    armed_before_token(slice, code, "fetch_request(")
}

fn armed_before_token(slice: &str, code: &str, fetch_token: &str) -> bool {
    let Some(fetch_at) = slice.find(fetch_token) else {
        return false;
    };
    let mut arms: Vec<usize> = [DEADLINE_CONST, "Delay::from"]
        .iter()
        .filter_map(|t| slice.find(t))
        .collect();
    arms.extend(helper_call_positions(slice, code));
    arms.iter().any(|arm| *arm < fetch_at)
}

fn stream_body_covered(slice: &str, code: &str) -> bool {
    let Some(stream_at) = slice.find(".stream()") else {
        return false;
    };
    let helpers = helper_call_positions(slice, code);
    let mut tokens: Vec<usize> = RACE_TOKENS
        .iter()
        .flat_map(|t| {
            slice
                .match_indices(t)
                .map(|(idx, _)| idx)
                .collect::<Vec<_>>()
        })
        .collect();
    tokens.extend(helpers.iter().copied());
    tokens.iter().any(|t| *t > stream_at)
}

fn capped_reader_body(code: &str) -> &str {
    fn_defs(code)
        .into_iter()
        .find(|(name, _)| name == "read_response_capped")
        .map(|(_, body)| body)
        .expect("read_response_capped must exist in runtime.rs")
}

fn capped_delegation(slice: &str, code: &str) -> bool {
    if !(slice.contains("read_response_capped") && slice.contains("MAX_RESULT_BYTES")) {
        return false;
    }
    let helper = capped_reader_body(code);
    helper.contains(".stream()") && helper.contains("push_chunk_capped")
}

fn delegated_body_covered(slice: &str, code: &str) -> bool {
    if !capped_delegation(slice, code) {
        return false;
    }
    let Some(read_at) = slice.find("read_response_capped") else {
        return false;
    };
    let tail = &slice[read_at..];
    let race_after = RACE_TOKENS.iter().any(|t| tail.contains(t));
    race_after && tail.contains("deadline.as_mut()")
}

#[test]
fn container_json_still_caps_the_reply_bytes() {
    let code = code();
    let slice = container_json_code(&code);
    assert!(
        slice.contains("fetch_request("),
        "container_json must keep exchanging through the port fetcher"
    );
    assert!(
        !slice.contains(".bytes()"),
        "container_json must stream the Container-chosen reply under the \
         cap, not collect it whole with `.bytes()` before rejecting it"
    );
    let inline = slice.contains(".stream()") && slice.contains("> MAX_RESULT_BYTES");
    assert!(
        inline || capped_delegation(slice, &code),
        "container_json must keep rejecting replies over MAX_RESULT_BYTES, \
         either with an inline `.stream()` read aborting past the cap or \
         by delegating to read_response_capped bounded by MAX_RESULT_BYTES"
    );
}

#[test]
fn stage_input_races_its_container_fetch_against_the_deadline() {
    let code = code();
    let slice = stage_input_code(&code);
    assert!(
        site_races_deadline(slice, &code),
        "stage_input must race `container.fetch_request(request)` against a \
         Delay armed from CONTAINER_FETCH_DEADLINE_MS (inline or via a shared \
         helper); today it awaits the fetch unbounded"
    );
    assert!(
        armed_before_fetch(slice, &code),
        "stage_input must arm the deadline before issuing fetch_request, so \
         slow headers count against the same 10 s total"
    );
}

#[test]
fn container_json_races_its_container_fetch_against_the_deadline() {
    let code = code();
    let slice = container_json_code(&code);
    assert!(
        site_races_deadline(slice, &code),
        "container_json must race `port.fetch_request(request)` against a \
         Delay armed from CONTAINER_FETCH_DEADLINE_MS (inline or via a shared \
         helper); today it awaits the fetch unbounded"
    );
    assert!(
        armed_before_fetch(slice, &code),
        "container_json must arm the deadline before issuing fetch_request, so \
         slow headers count against the same 10 s total"
    );
}

#[test]
fn deadline_at_both_sites_covers_the_body_read_not_only_headers() {
    let code = code();
    let stage = stage_input_code(&code);
    assert!(
        !stage.contains(".bytes()"),
        "stage_input must perform no body read outside the deadline: the \
         PUT reply is cancelled, not collected"
    );
    assert!(
        stage.contains("cancel"),
        "stage_input must still dispose of the PUT reply by cancelling it"
    );
    let json = container_json_code(&code);
    assert!(
        stream_body_covered(json, &code) || delegated_body_covered(json, &code),
        "container_json's body read must be inside the deadline, not a bare \
         await after a headers-only race: either a streamed `.stream()` read \
         raced against it, or a read_response_capped(..., MAX_RESULT_BYTES) \
         future raced against the same deadline"
    );
}

#[test]
fn each_site_arms_once_from_its_budget_in_millis() {
    let code = code();
    for (name, slice) in [
        ("stage_input", stage_input_code(&code)),
        ("container_json", container_json_code(&code)),
        ("fetch_output", fetch_output_code(&code)),
    ] {
        let flat = collapse_ws(slice);
        assert_eq!(
            flat.matches("Duration::from_millis(budget_ms)").count(),
            1,
            "{name} must arm its deadline exactly once as \
             `Duration::from_millis(budget_ms)`"
        );
        assert!(
            !flat.contains("Duration::from_secs("),
            "{name} must not arm with from_secs: budget_ms is already milliseconds"
        );
    }
}

#[test]
fn container_json_selects_the_repair_budget_by_path() {
    let code = code();
    assert!(
        code.contains("const CONTAINER_REPAIR_DEADLINE_MS: u64 = 150_000;"),
        "runtime.rs must declare `const CONTAINER_REPAIR_DEADLINE_MS: u64 = 150_000;`"
    );
    let raw = fn_slice(
        RUNTIME_RS,
        "async fn container_json",
        "async fn read_object_capped",
    );
    assert!(
        collapse_ws(raw).contains("let budget_ms = if path == \"/repair\" {"),
        "container_json must derive budget_ms by selecting on `path == \"/repair\"`"
    );
    let slice = container_json_code(&code);
    let repair_at = slice
        .find("CONTAINER_REPAIR_DEADLINE_MS")
        .expect("container_json must reference CONTAINER_REPAIR_DEADLINE_MS");
    let base_at = slice
        .find(DEADLINE_CONST)
        .expect("container_json must keep CONTAINER_FETCH_DEADLINE_MS as the base arm");
    assert!(
        repair_at < base_at,
        "container_json must arm CONTAINER_REPAIR_DEADLINE_MS for /repair with \
         CONTAINER_FETCH_DEADLINE_MS as the other (else) arm, in that order"
    );
}

#[test]
fn stage_and_output_budgets_scale_with_transfer_size() {
    let code = code();
    let stage = collapse_ws(stage_input_code(&code));
    assert!(
        stage.contains(
            "let budget_ms = CONTAINER_FETCH_DEADLINE_MS.saturating_add(file.size.saturating_div(1024));"
        ),
        "stage_input must derive budget_ms as the 10 s base plus file.size/1024 ms"
    );
    let output = collapse_ws(fetch_output_code(&code));
    assert!(
        output.contains(
            "let budget_ms = CONTAINER_FETCH_DEADLINE_MS.saturating_add(output.size.saturating_div(1024));"
        ),
        "fetch_output must derive budget_ms as the 10 s base plus output.size/1024 ms"
    );
}

#[test]
fn stage_input_drain_transport_error_falls_through_to_status() {
    let code = code();
    let slice = stage_input_code(&code);
    assert!(
        collapse_ws(slice).contains("let _ = stream.cancel();"),
        "stage_input must cancel the unread PUT reply with its result ignored, \
         via `let _ = stream.cancel();`"
    );
    assert!(
        !slice.contains(".bytes()"),
        "stage_input must not read the PUT reply it cancels"
    );
    assert!(
        !slice.contains("cancel().map_err") && !slice.contains("cancel()?"),
        "stage_input's cancel must not map a disposal failure to a fault: \
         the status match owns the verdict"
    );
    assert!(
        slice.contains("201 =>") && slice.contains("400 | 413"),
        "stage_input must keep mapping the known status after the drain"
    );
}

#[test]
fn fetch_output_races_fetch_and_put_against_the_deadline() {
    let code = code();
    let slice = fetch_output_code(&code);
    assert!(
        site_races_deadline(slice, &code),
        "fetch_output must race its Container fetch against a Delay armed \
         from CONTAINER_FETCH_DEADLINE_MS"
    );
    assert!(
        armed_before_token(slice, &code, ".fetch(url,"),
        "fetch_output must arm the deadline before issuing its Container fetch"
    );
    assert!(
        slice.matches("poll_fn").count() >= 2,
        "fetch_output must race BOTH the fetch and the R2 put against the \
         deadline (one race each)"
    );
    let put_at = slice
        .find(".put(")
        .expect("fetch_output must relay the output into R2 with .put(");
    assert!(
        slice[put_at..].contains("poll_fn"),
        "fetch_output's R2 put must itself be raced against the deadline, \
         not awaited bare after a headers-only race"
    );
    assert!(
        slice[put_at..].contains("deadline.as_mut()"),
        "fetch_output's R2 put race must poll the armed deadline, not race \
         the put against anything else"
    );
    assert!(
        !slice.contains(".bytes()"),
        "fetch_output streams its output; it must not materialise it via .bytes()"
    );
}

#[test]
fn deadline_expiry_yields_none_at_every_race() {
    for (name, start, next, expected) in [
        (
            "stage_input",
            "async fn stage_input",
            "async fn fetch_output",
            1,
        ),
        (
            "container_json",
            "async fn container_json",
            "async fn read_object_capped",
            2,
        ),
        (
            "fetch_output",
            "async fn fetch_output",
            "async fn container_json",
            2,
        ),
    ] {
        let flat = collapse_ws(fn_slice(RUNTIME_RS, start, next));
        assert_eq!(
            flat.matches("return Poll::Ready(None);").count(),
            expected,
            "{name} must yield `None` on deadline expiry at every race \
             ({expected}x `return Poll::Ready(None);`): an expired race \
             must never succeed with an empty body"
        );
        assert!(
            !flat.contains("Some(Ok(Vec::new()))"),
            "{name} must not succeed an expired race with an empty body"
        );
    }
    let json_flat = collapse_ws(fn_slice(
        RUNTIME_RS,
        "async fn container_json",
        "async fn read_object_capped",
    ));
    let body_race = json_flat
        .split_once("let bytes = std::future::poll_fn")
        .expect("container_json must race its body read via `let bytes = std::future::poll_fn`")
        .1;
    assert!(
        body_race.contains("return Poll::Ready(None);"),
        "container_json body race must yield `None` on expiry, not an empty Ok body"
    );
}

#[test]
fn deadline_expiry_maps_none_to_502_container_unavailable() {
    let stage_flat = collapse_ws(fn_slice(
        RUNTIME_RS,
        "async fn stage_input",
        "async fn fetch_output",
    ));
    assert_eq!(
        stage_flat
            .matches("Some(Err(_)) | None => return Err(ApiFault::new(502,")
            .count(),
        1,
        "stage_input must map fetch expiry (`None`) to 502 container_unavailable"
    );
    let json_flat = collapse_ws(fn_slice(
        RUNTIME_RS,
        "async fn container_json",
        "async fn read_object_capped",
    ));
    assert_eq!(
        json_flat
            .matches("Some(Err(_)) | None => return Err(ApiFault::new(502,")
            .count(),
        2,
        "container_json must map BOTH fetch and body expiry to 502 \
         (one `Some(Err(_)) | None` arm each)"
    );
    let body_tail = json_flat
        .split_once("let bytes = std::future::poll_fn")
        .expect("container_json must race its body read via `let bytes = std::future::poll_fn`")
        .1;
    assert!(
        body_tail.contains("Some(Err(_)) | None => return Err(ApiFault::new(502,"),
        "container_json body race (`runtime.rs:584-599`) must map expiry \
         (`None`) to 502 container_unavailable"
    );
    let output_flat = collapse_ws(fn_slice(
        RUNTIME_RS,
        "async fn fetch_output",
        "async fn container_json",
    ));
    assert_eq!(
        output_flat
            .matches("Some(Err(_)) | None => return Err(ApiFault::new(502,")
            .count(),
        1,
        "fetch_output must map fetch expiry (`None`) to 502 container_unavailable"
    );
    let put_tail = output_flat
        .split_once(".put(")
        .expect("fetch_output must relay the output into R2 with .put(")
        .1;
    assert!(
        put_tail.contains("None => Err(ApiFault::new(502,"),
        "fetch_output R2 put race (`runtime.rs:463-479`) must map expiry \
         (`None`) to 502 container_unavailable, not Ok"
    );
    assert!(
        !put_tail.contains("None => Ok(())"),
        "fetch_output R2 put must not report an expired put as stored"
    );
}
