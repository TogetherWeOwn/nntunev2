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
            self.send(named, "PUT", &format!("/v1/me/hidden/tracks/{SONG}"), r#"{"title":"One","artist":"Two"}"#, &[]),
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

#[test]
fn a_page_older_than_the_sign_in_writes_nothing_for_the_next_listener() {
    let h = two_listeners();
    let browser = Browser::new(&h);
    browser.cookies.borrow_mut().insert(session::COOKIE_NAME.into(), magic_login(&h, "alice@example.com").split_once('=').unwrap().1.into());
    assert_eq!(browser.writes(false), WRITTEN, "the site of before, and nobody else has signed in");
    assert_eq!(browser.writes(true), WRITTEN, "a new tab");
    assert_eq!(browser.writes(false), WRITTEN, "the new tab changes nothing for the old one of the same listener");

    browser.sign_in(true, "bob@example.com");
    assert_eq!(browser.writes(false), REFUSED);
    assert_eq!(browser.writes(true), WRITTEN);
    let refused = browser.send(false, "POST", "/v1/me/playlists", "{}", &[]);
    assert_eq!(refused.body, r#"{"error":"this page is older than the sign-in, reload it"}"#);

    browser.sign_in(true, "alice@example.com");
    assert_eq!(browser.writes(false), REFUSED, "a page cannot tell which of her sign-ins it is of");

    // Another browser of the same listener is not touched, with a page of before or of now.
    let phone = Browser::new(&h);
    phone.cookies.borrow_mut().insert(session::COOKIE_NAME.into(), magic_login(&h, "alice@example.com").split_once('=').unwrap().1.into());
    assert_eq!((phone.writes(false), phone.writes(true)), (WRITTEN.to_vec(), WRITTEN.to_vec()));
}

#[test]
fn a_page_of_before_goes_on_until_the_browser_has_shown_the_new_site() {
    let h = two_listeners();
    let browser = Browser::new(&h);
    // The API is new and the site is not. Whoever signs in now gets a page of before.
    browser.sign_in(false, "bob@example.com");
    assert_eq!(browser.writes(false), WRITTEN);
    // The site is new too, and one of its pages is open.
    assert_eq!(browser.writes(true), WRITTEN);
    assert_eq!(browser.writes(false), REFUSED);
    // A sign-in page that was left open from before still signs in, and is followed by a page of now.
    browser.sign_in(false, "alice@example.com");
    assert_eq!(browser.writes(false), REFUSED);
    assert_eq!(browser.writes(true), WRITTEN);
}

#[test]
fn a_page_older_than_the_sign_in_can_still_read_sign_out_and_keep_its_unsent_playlists() {
    let h = two_listeners();
    let browser = Browser::new(&h);
    browser.sign_in(true, "bob@example.com");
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
