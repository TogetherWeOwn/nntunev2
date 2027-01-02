/// A browser with the cookies that the API gave it. `named` is a page of now, which sends `x-nntune-page`.
struct Browser<'a> {
    h: &'a Harness,
    cookies: std::cell::RefCell<std::collections::BTreeMap<String, String>>,
}

impl<'a> Browser<'a> {
    fn new(h: &'a Harness) -> Self {
        Self { h, cookies: Default::default() }
    }

    fn cookie(&self) -> String {
        self.cookies.borrow().iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("; ")
    }

    fn send(&self, named: bool, method: &str, path: &str, body: &str, headers: &[(&str, &str)]) -> Response {
        let request = Request {
            method: method.into(),
            path: path.into(),
            cookie: Some(self.cookie()),
            origin: Some(ORIGIN.into()),
            authorization: None,
            stripe_signature: None,
            body: body.into(),
        };
        let mut headers: HashMap<String, String> = headers.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
        if named {
            headers.insert("x-nntune-page".into(), "1".into());
        }
        let response = block_on(crate::worker_entry::handle_with_transport_headers(&self.h.ctx(), request, &headers));
        let given = response.extra_headers.iter().filter(|(name, _)| name == "set-cookie").map(|(_, value)| value);
        for set in given.chain(&response.set_cookie) {
            let (name, value) = set.split(';').next().unwrap().split_once('=').unwrap();
            self.cookies.borrow_mut().insert(name.into(), value.into());
        }
        response
    }

    fn sign_in(&self, named: bool, email: &str) {
        self.h.call("POST", "/v1/auth/magic/start", serde_json::json!({"email": email}));
        let token = self.h.mailer.sent.borrow().last().unwrap().1.clone();
        // A link is refused while someone else is signed in here.
        self.cookies.borrow_mut().remove(session::COOKIE_NAME);
        let done = self.send(named, "POST", "/v1/auth/magic/finish", &serde_json::json!({"token": token}).to_string(), &[]);
        assert_eq!(done.status, 200, "{}", done.body);
    }

    /// What main's page asks before Play next: who is signed in now. The answer to a stale page is the next listener.
    fn asks_who(&self, named: bool) -> String {
        let reply = self.send(named, "GET", "/v1/me/likes/session", "", &[]);
        assert_eq!(reply.status, 200, "{}", reply.body);
        serde_json::from_str::<serde_json::Value>(&reply.body).unwrap()["session_binding"].as_str().unwrap().into()
    }

    /// Save, Hide and Play next, as a page sends them. The fake store has only the hidden list, so for the two others 503 is a request that got there.
    fn writes(&self, named: bool) -> Vec<u16> {
        const SONG: &str = "aaaaaaaa-0000-4000-8000-000000000001";
        let binding = self.asks_who(named);
        let sync = r#"{"device_id":"tab-1","label":"Chrome on Mac","kind":"desktop"}"#;
        [
            self.send(named, "POST", "/v1/me/playlists", r#"{"name":"Mix"}"#, &[]),
            self.send(named, "PUT", &format!("/v1/me/hidden/tracks/{SONG}"), r#"{"title":"One","artist":"Two"}"#, &[("x-nntune-session-binding", &binding)]),
            self.send(named, "POST", "/v1/me/devices/sync", sync, &[("x-nntune-session-binding", &binding)]),
        ]
        .iter()
        .map(|reply| reply.status)
        .collect()
    }
}

fn two_listeners() -> Harness {
    let h = harness();
    seed_user(&h, "alice", "alice@example.com");
    seed_user(&h, "bob", "bob@example.com");
    h
}

const WRITTEN: [u16; 3] = [503, 200, 503];
const REFUSED: [u16; 3] = [412; 3];

/// The next listener's browser as the API and the web app of before leave it: a session and nothing that tells who was here.
fn signed_in_before<'a>(h: &'a Harness, email: &str) -> Browser<'a> {
    let browser = Browser::new(h);
    let session = magic_login(h, email);
    browser.cookies.borrow_mut().insert(session::COOKIE_NAME.into(), session.split_once('=').unwrap().1.into());
    browser
}

#[test]
fn an_older_page_writes_nothing_for_someone_who_signed_in_before_the_release() {
    let h = two_listeners();
    let browser = signed_in_before(&h, "bob@example.com");
    assert_eq!(browser.writes(false), REFUSED, "the first requests after the API is out");
    let refused = browser.send(false, "POST", "/v1/me/playlists", "{}", &[]);
    assert_eq!(refused.body, r#"{"error":"this page is from an older web app, reload it"}"#);
    assert_eq!(browser.writes(true), WRITTEN, "his own page of now");
    assert_eq!(browser.writes(false), REFUSED, "and after it");
    for named in [false, true] {
        assert_eq!(browser.send(named, "POST", "/v1/session/refresh", "", &[]).status, 200);
        assert_eq!(browser.writes(false), REFUSED, "a refreshed session");
        assert_eq!(browser.writes(true), WRITTEN);
    }
}

#[test]
fn an_older_page_writes_nothing_after_any_sign_in() {
    let h = two_listeners();
    let browser = Browser::new(&h);
    // The API is out and the web app is not, or the release falls between the two halves of a sign-in.
    browser.sign_in(false, "bob@example.com");
    assert_eq!(browser.writes(false), REFUSED);
    assert_eq!(browser.writes(true), WRITTEN);
    assert_eq!(browser.writes(false), REFUSED);
    // On a page of now, and back to the listener before: a page cannot tell which of her sign-ins it is of.
    for email in ["alice@example.com", "bob@example.com", "alice@example.com"] {
        browser.sign_in(true, email);
        assert_eq!(browser.writes(false), REFUSED);
        assert_eq!(browser.writes(true), WRITTEN);
    }
}

/// Every write that the web app and the API agree on, so a new one has to be decided on here too.
#[test]
fn an_older_page_can_only_sign_in_and_out() {
    let h = two_listeners();
    let browser = signed_in_before(&h, "bob@example.com");
    let contract: serde_json::Value = serde_json::from_str(include_str!("api-web-contract.json")).unwrap();
    let routes = contract["routes"].as_array().unwrap().iter().map(|route| {
        let text = |key: &str| route[key].as_str().unwrap().to_string();
        (text("method"), text("path"))
    });
    let others = [("POST", "/v1/me/export"), ("POST", "/v1/plays"), ("DELETE", "/v1/me/devices/tab-1"), ("PUT", "/v1/me/library/album/x/pin"), ("POST", "/v1/me/playlists?daylist=morning")];
    let mut open: Vec<String> = Vec::new();
    for (method, path) in routes.chain(others.map(|(method, path)| (method.into(), path.into()))) {
        if method == "GET" {
            continue;
        }
        let request = |cookie: Option<String>, authorization: Option<String>| Request {
            method: method.clone(), path: path.clone(), cookie, authorization, origin: Some(ORIGIN.into()), stripe_signature: None, body: Vec::new(),
        };
        let refused = |req: &Request, named| crate::handlers::refuse_older_page(req, named).map(|response| response.status);
        let by_cookie = request(Some(browser.cookie()), None);
        assert_eq!(refused(&by_cookie, true), None, "{method} {path}");
        assert_eq!(refused(&request(None, None), false), None, "nobody is signed in: {method} {path}");
        assert_eq!(refused(&request(None, Some("Bearer ntk_test".into())), false), None, "a native app: {method} {path}");
        match refused(&by_cookie, false) {
            None => open.push(format!("{method} {path}")),
            status => assert_eq!(status, Some(412)),
        }
    }
    open.sort();
    open.dedup();
    assert_eq!(open, [
        "POST /v1/auth/magic/finish",
        "POST /v1/auth/magic/start",
        "POST /v1/auth/passkey/login/finish",
        "POST /v1/auth/passkey/login/start",
        "POST /v1/auth/passkey/register/finish",
        "POST /v1/auth/passkey/register/start",
        "POST /v1/session/logout",
        "POST /v1/session/refresh",
    ]);
}

#[test]
fn an_older_page_can_still_read_sign_out_and_keep_its_unsent_playlists() {
    let h = two_listeners();
    let browser = signed_in_before(&h, "bob@example.com");
    let import = browser.send(false, "POST", "/v1/me/playlists/import", r#"{"playlists": [{"local_id": "old", "name": "Old", "track_mbids": []}]}"#, &[]);
    assert_eq!(import.status, 412);
    assert!(import.set_cookie.is_some_and(|set| set.starts_with("__Host-nntune-old-page=1;")), "held until its reload, as before");
    browser.cookies.borrow_mut().remove("__Host-nntune-old-page");
    assert_eq!(browser.send(false, "GET", "/v1/me/likes", "", &[]).status, 200);
    assert_eq!(browser.send(false, "POST", "/v1/session/refresh", "", &[]).status, 200);
    assert_eq!(browser.send(false, "POST", "/v1/session/revoke-all", "", &[]).status, 412);
    assert_eq!(browser.send(false, "POST", "/v1/session/logout", "", &[]).status, 200);
    assert_eq!(browser.send(false, "POST", "/v1/me/playlists", "{}", &[]).status, 401, "signed out");
}
