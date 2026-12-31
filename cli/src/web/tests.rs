use super::*;
use crate::floor::Options;
use proptest::prelude::*;
use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::sync::mpsc::{Receiver, channel};

const FILES: &[File] = &[("/", "text/html", b"<title>the page</title>")];

/// A command, for anybody inside.
const STOP: &str = r#"{"do":"stop"}"#;

struct Site {
    server: Arc<Server<Box<Inside>>>,
    at: SocketAddrV4,
    /// What got inside.
    asked: Receiver<Asked>,
    /// What was written down of a network, if it is on one, and its password.
    network: Option<(Receiver<Value>, String)>,
}

type Inside = dyn Fn(Asked) -> Reply + Send + Sync;

/// A server whose inside tells what it is asked, then answers by `inside`.
fn site_with(limit: Duration, inside: impl Fn() -> Reply + Send + Sync + 'static) -> Site {
    site_on(None, limit, inside)
}

/// The same on a network, which has the addresses that `has` tells.
fn site_on(
    has: Option<fn(Ipv4Addr) -> bool>,
    limit: Duration,
    inside: impl Fn() -> Reply + Send + Sync + 'static,
) -> Site {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let at = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr().unwrap().port());
    let (tell, asked) = channel();
    let inside: Box<Inside> = Box::new(move |asked| {
        let _ = tell.send(asked);
        inside()
    });
    let (network, told) = match has.map(network_of) {
        Some((network, told)) => (Some(network), Some(told)),
        None => (None, None),
    };
    let server = Arc::new(Server::new(at, FILES, limit, network, inside));
    let serving = Arc::clone(&server);
    std::thread::spawn(move || serving.serve(&listener));
    let network = told;
    Site {
        server,
        at,
        asked,
        network,
    }
}

fn network_of(has: fn(Ipv4Addr) -> bool) -> (Network, (Receiver<Value>, String)) {
    let (password, shown) = lan::Password::new().unwrap();
    let (write, written) = channel();
    let network = Network {
        has,
        tls: wire::tests::config(),
        password,
        record: Box::new(move |of| write.send(of.clone()).map_err(|e| e.to_string())),
    };
    (network, (written, shown))
}

/// A site on a network, whose addresses are those tests connect from.
fn network(limit: Duration) -> Site {
    let inside = || Reply::whole(200, "text/plain", &b"inside"[..]);
    site_on(Some(|ip| ip.is_loopback()), limit, inside)
}

fn site() -> Site {
    site_with(LIMIT, || Reply::whole(200, "text/plain", &b"inside"[..]))
}

impl Site {
    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(self.at).unwrap();
        // A reply that never ends fails its test instead of holding it.
        stream.set_read_timeout(Some(2 * LIMIT)).unwrap();
        stream
    }

    /// What comes back for `request`, all of it.
    fn raw(&self, request: &[u8]) -> String {
        fn both(mut stream: impl Read + Write, request: &[u8]) -> Vec<u8> {
            let mut reply = Vec::new();
            let _ = stream.write_all(request);
            let _ = stream.read_to_end(&mut reply);
            reply
        }
        let stream = self.connect();
        let reply = match self.network {
            Some(_) => both(wire::tests::client(stream), request),
            None => both(stream, request),
        };
        String::from_utf8(reply).unwrap()
    }

    /// A request with the right `Host` and `Origin`, and these `headers`.
    fn request(&self, line: &str, headers: &str, body: &str) -> String {
        let at = self.at;
        let scheme = self.network.as_ref().map_or("http", |_| "https");
        format!(
            "{line} HTTP/1.1\r\nHost: {at}\r\nOrigin: {scheme}://{at}\r\nContent-Length: {}\r\n\
             {headers}\r\n{body}",
            body.len()
        )
    }

    fn ask(&self, line: &str, headers: &str, body: &str) -> String {
        self.raw(self.request(line, headers, body).as_bytes())
    }

    /// The command that got inside.
    fn did(&self) -> Value {
        match self.asked.recv().unwrap() {
            Asked::Do(command, _) => command,
            other => panic!("{other:?}"),
        }
    }

    fn enter(&self, secret: &str) -> String {
        self.enter_as("Ana", secret)
    }

    fn enter_as(&self, name: &str, secret: &str) -> String {
        let body = json!({ "secret": secret, "name": name }).to_string();
        self.ask("POST /enter", "", &body)
    }

    /// Gets in: the headers that prove it, the cookie's and the token's.
    fn session(&self) -> (String, String) {
        let reply = self.enter(&self.server.door.link().unwrap());
        assert_eq!(status(&reply), 200, "{reply}");
        Self::keys(&reply)
    }

    /// The headers that prove the session that `reply` gives.
    fn keys(reply: &str) -> (String, String) {
        let set = reply.split("Set-Cookie: ").nth(1).unwrap();
        let cookie = set.split(';').next().unwrap();
        let body: Value = serde_json::from_str(reply.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let token = body["token"].as_str().unwrap();
        (
            format!("Cookie: {cookie}\r\n"),
            format!("X-Rhizo-Token: {token}\r\n"),
        )
    }

    /// [`session`](Self::session) with no request, for a server whose limit
    /// one could miss on a busy machine.
    fn session_at_the_door(&self) -> String {
        self.session_from(true)
    }

    /// One that began on this computer if `here`.
    fn session_from(&self, here: bool) -> String {
        let door = &self.server.door;
        let host = &self.server.hosts[0];
        let guest = door::Guest {
            name: "Ana".into(),
            address: Ipv4Addr::new(192, 168, 1, 9),
        };
        let keys = door.begin(host, (!here).then_some(guest), Instant::now());
        let keys = keys.unwrap();
        format!(
            "Cookie: {}={}\r\nX-Rhizo-Token: {}\r\n",
            self.server.cookie, keys.cookie, keys.token
        )
    }
}

fn status(reply: &str) -> u16 {
    let code = reply.split(' ').nth(1);
    code.unwrap_or_else(|| panic!("no reply: {reply:?}"))
        .parse()
        .unwrap()
}

/// Spec `web-chat`, "A link used twice". A wrong secret does not use it up,
/// and a new link ends the one before.
#[test]
fn a_link_works_once() {
    let site = site();
    let old = site.server.door.link().unwrap();
    let link = site.server.door.link().unwrap();
    assert_eq!(link.len(), 32);
    for wrong in ["", "0", &old, &link[1..]] {
        assert_eq!(status(&site.enter(wrong)), 403, "{wrong}");
    }
    let first = site.enter(&link);
    assert_eq!(status(&first), 200);
    assert!(
        first.contains("; Path=/; HttpOnly; SameSite=Strict\r\n"),
        "{first}"
    );
    assert_eq!(status(&site.enter(&link)), 403);
}

/// Spec `web-chat`, "Every request proves its session".
#[test]
fn a_request_needs_both_secrets_of_one_session() {
    let site = site();
    let (cookie, token) = site.session();
    let (cookie2, token2) = site.session();
    for line in [
        "GET /events",
        "GET /task?id=1",
        "GET /files",
        "GET /picture",
        "POST /do",
        "POST /administer",
    ] {
        for headers in [
            String::new(),
            cookie.clone(),
            token.clone(),
            format!("{cookie}{token2}"),
            format!("{cookie2}{token}"),
            // Two tokens are none.
            format!("{cookie}{token}{token}"),
            format!("{}{token}", cookie.replace("rhizo-", "rhizo")),
        ] {
            assert_eq!(status(&site.ask(line, &headers, "{}")), 403, "{headers}");
        }
    }
    assert!(site.asked.try_recv().is_err(), "something got inside");

    let both = format!("{cookie}{token}");
    let reply = site.ask("GET /task?id=1", &both, "");
    assert!(reply.ends_with("\r\n\r\ninside"), "{reply}");
    assert_eq!(site.asked.recv().unwrap(), Asked::Task("id=1".into()));
    site.ask("POST /do", &both, STOP);
    assert_eq!(site.did(), json!({ "do": "stop" }));
    // One that another server of this address set does not get in the way.
    let more = both.replace("Cookie: ", &format!("Cookie: rhizo-{}=x; ", site.at.port()));
    assert_eq!(status(&site.ask("GET /events", &more, "")), 200);
}

/// Spec `web-chat`, "A page open in the same browser" and "A name that
/// points here": refused with both secrets too.
#[test]
fn another_host_or_origin_is_refused() {
    let site = site();
    let (cookie, token) = site.session();
    let (at, port) = (site.at.to_string(), site.at.port());
    let good = site.request("POST /do", &format!("{cookie}{token}"), STOP);
    let host = format!("Host: {at}\r\n");
    let refused = |request: &str| {
        assert_eq!(status(&site.raw(request.as_bytes())), 403, "{request}");
    };
    for other in [
        String::new(),
        "Host: 127.0.0.1\r\n".into(),
        "Host: localhost\r\n".into(),
        format!("Host: localhost:{}\r\n", port ^ 1),
        format!("Host: localhost:{port}.example\r\n"),
        format!("Host: localhost.example:{port}\r\n"),
        format!("Host: evil-localhost:{port}\r\n"),
        format!("Host: evil.example:{port}\r\n"),
        format!("{host}{host}"),
        format!("{host}Host: localhost:{port}\r\n"),
    ] {
        refused(&good.replace(&host, &other));
        refused(&format!("GET / HTTP/1.1\r\n{other}\r\n"));
    }
    let origin = format!("Origin: http://{at}\r\n");
    let named = format!("Origin: http://localhost:{port}\r\n");
    for other in [
        String::new(),
        "Origin: null\r\n".into(),
        format!("Origin: https://{at}\r\n"),
        format!("Origin: http://127.0.0.1:{}\r\n", port ^ 1),
        format!("Origin: http://localhost:{}\r\n", port ^ 1),
        named,
    ] {
        let request = good.replace(&origin, &other);
        refused(&request);
        refused(&request.replace("/do", "/enter"));
    }
    // The other way round.
    let by_name = good.replace(&host, &format!("Host: localhost:{port}\r\n"));
    refused(&by_name);
    refused(&by_name.replace("/do", "/enter"));
    assert!(site.asked.try_recv().is_err(), "something got inside");
    assert_eq!(status(&site.raw(good.as_bytes())), 200);
}

/// The server is also `localhost`, for the browser of a Windows with WSL2. A
/// session is by one of the names, and a link lets in by one of them.
#[test]
fn a_session_is_by_the_name_it_began_with() {
    let site = site();
    let (at, port) = (site.at.to_string(), site.at.port());
    let named = |request: String| request.replace(&at, &format!("localhost:{port}"));
    let link = site.server.door.link().unwrap();
    let body = json!({ "secret": link }).to_string();
    let enter = site.request("POST /enter", "", &body);
    let reply = site.raw(named(enter.clone()).as_bytes());
    assert_eq!(status(&reply), 200, "{reply}");
    assert_eq!(
        status(&site.raw(enter.as_bytes())),
        403,
        "a link used twice"
    );

    let by_name = Site::keys(&reply);
    let by_address = site.session();
    for ((cookie, token), name) in [(by_name, true), (by_address, false)] {
        for line in ["GET /events", "POST /do"] {
            let request = site.request(line, &format!("{cookie}{token}"), STOP);
            let (own, other) = match name {
                true => (named(request.clone()), request),
                false => (request.clone(), named(request)),
            };
            assert_eq!(status(&site.raw(other.as_bytes())), 403, "{other}");
            assert!(site.asked.try_recv().is_err(), "something got inside");
            assert_eq!(status(&site.raw(own.as_bytes())), 200, "{own}");
            site.asked.try_recv().unwrap();
        }
    }
}

/// Spec `web-models`, "From the network": a session that did not begin on
/// this computer administers nothing, and what it sends is not read. It does
/// the rest. Every command has a row, and one without is none.
#[test]
fn only_this_computer_administers() {
    let site = site();
    let (network, here) = (site.session_from(false), site.session_from(true));
    let (line, command) = ("POST /administer", r#"{"do":"models"}"#);
    assert_eq!(status(&site.ask(line, &network, command)), 403);
    // Its body never comes, and is not waited for.
    let request = site.request(line, &network, "");
    for length in ["1000", "99999999999999999999999", "x"] {
        let request = request.replace("Content-Length: 0", &format!("Content-Length: {length}"));
        assert_eq!(status(&site.raw(request.as_bytes())), 403, "{length}");
    }
    assert!(site.asked.try_recv().is_err(), "something got inside");
    for (name, who) in commands::COMMANDS {
        let command = json!({ "do": name });
        for (keys, may) in [(&network, *who == Who::All), (&here, true)] {
            let (right, wrong) = match who {
                Who::All => ("POST /do", "POST /administer"),
                Who::Here => ("POST /administer", "POST /do"),
            };
            let text = command.to_string();
            assert_eq!(status(&site.ask(wrong, keys, &text)), 403, "{name}");
            assert!(site.asked.try_recv().is_err(), "{name} got inside");
            let got = status(&site.ask(right, keys, &text));
            assert_eq!(got, if may { 200 } else { 403 }, "{name}");
            if may {
                assert_eq!(site.did(), command);
            }
        }
    }
    assert!(site.asked.try_recv().is_err(), "something got inside");
    let none = r#"{"do":"administer"}"#;
    for (path, keys) in [("POST /do", &network), ("POST /do", &here), (line, &here)] {
        assert_eq!(status(&site.ask(path, keys, none)), 400);
    }

    assert_eq!(status(&site.ask(line, &here, command)), 200);
    let models = json!({ "do": "models" });
    let session = || match site.asked.recv().unwrap() {
        Asked::Do(command, by) if command == models => by.session,
        other => panic!("{other:?}"),
    };
    let first = session();
    // Each has its own.
    let other = site.session_from(true);
    for (keys, same) in [(&here, true), (&other, false)] {
        assert_eq!(status(&site.ask(line, keys, command)), 200);
        assert_eq!(session() == first, same);
    }
    assert_eq!(status(&site.ask("GET /administer", &here, "")), 405);
}

/// The page asks each command where the table has it, and there is no other.
#[test]
fn the_page_asks_by_the_table() {
    let page = include_str!("../../page/src/server.ts");
    let asked = page.split("{ do: \"").collect::<Vec<_>>();
    let mut there: Vec<_> = (asked.windows(2))
        .map(|two| {
            let call = two[0].rsplit("this.").next().unwrap();
            let who = match call.starts_with("administer") {
                true => Who::Here,
                false => Who::All,
            };
            (two[1].split('"').next().unwrap(), who)
        })
        .collect();
    let mut table = commands::COMMANDS.to_vec();
    there.sort_by_key(|(name, _)| *name);
    there.dedup();
    table.sort_by_key(|(name, _)| *name);
    assert_eq!(there, table);
}

/// The link is by name only where Windows needs it so.
#[test]
fn the_link_is_by_name_in_wsl() {
    let at = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 7446);
    for release in [
        "6.6.87.2-microsoft-standard-WSL2\n",
        "4.4.0-19041-Microsoft",
    ] {
        assert_eq!(shown(at, release), "localhost:7446");
    }
    for release in ["6.8.0-49-generic\n", ""] {
        assert_eq!(shown(at, release), "127.0.0.1:7446");
    }
}

/// No `GET` changes anything.
#[test]
fn a_get_is_no_command() {
    let site = site();
    let (cookie, token) = site.session();
    let both = format!("{cookie}{token}");
    let link = site.server.door.link().unwrap();
    let body = json!({ "secret": link }).to_string();
    assert_eq!(status(&site.ask("GET /do", &both, "{}")), 405);
    assert_eq!(status(&site.ask("GET /enter", &both, &body)), 404);
    assert_eq!(status(&site.ask("PUT /do", &both, "{}")), 405);
    assert_eq!(status(&site.ask("POST /events", &both, "{}")), 405);
    assert!(site.asked.try_recv().is_err(), "something got inside");
    assert_eq!(status(&site.enter(&link)), 200);
}

/// A request refused for its `Host`, its `Origin` or its session is refused
/// before anything else in it is looked at: what is wrong with the rest does
/// not change the answer, and the body, which never comes, is not waited for.
#[test]
fn a_refused_request_is_read_no_further() {
    let site = site();
    let at = site.at;
    let own = format!("Host: {at}\r\nOrigin: http://{at}\r\n");
    for (line, headers) in [
        // Not even the method, for another host.
        ("nonsense", "Host: evil.example\r\n"),
        ("POST /enter HTTP/1.1", &format!("Host: {at}\r\n")),
        ("POST /do HTTP/1.1", &own),
        ("POST /nowhere HTTP/1.1", &own),
    ] {
        for length in ["1000", "99999999999999999999999", "x"] {
            let head = format!("{line}\r\n{headers}no colon\r\nContent-Length: {length}\r\n\r\n");
            let reply = site.raw(head.as_bytes());
            assert_eq!(status(&reply), 403, "{head}");
        }
    }
}

/// The page is served to anybody here, with the policy of design D7, which
/// every other reply has too.
#[test]
fn every_reply_has_the_policy() {
    let site = site();
    let page = site.raw(format!("GET / HTTP/1.1\r\nHost: {}\r\n\r\n", site.at).as_bytes());
    assert!(page.ends_with("\r\n\r\n<title>the page</title>"), "{page}");
    for reply in [page, site.ask("GET /events", "", "")] {
        for header in [
            "Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; \
             font-src 'self'; img-src blob:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; \
             require-trusted-types-for 'script'; trusted-types 'none'",
            "X-Content-Type-Options: nosniff",
            "Referrer-Policy: no-referrer",
            "Cache-Control: no-store",
            "Cross-Origin-Resource-Policy: same-origin",
            "Cross-Origin-Opener-Policy: same-origin",
        ] {
            assert!(reply.contains(&format!("\r\n{header}\r\n")), "{header}");
        }
        assert!(!reply.contains("Access-Control"), "{reply}");
    }
}

/// Every file the build made is served, and no other.
#[test]
fn the_whole_page_is_served() {
    let dist = concat!(env!("CARGO_MANIFEST_DIR"), "/page/dist");
    let built = std::fs::read_dir(dist).unwrap();
    let mut built: Vec<_> = built
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    built.sort();
    let mut served: Vec<_> = PAGE.iter().map(|(at, ..)| &at[1..]).collect();
    served.sort();
    assert_eq!(served[0], "", "the page itself");
    served[0] = "index.html";
    served.sort();
    assert_eq!(built, served);
}

/// The bounds of a head and of a body: what fits is taken, one byte more
/// is not.
#[test]
fn long_requests_are_refused() {
    let site = site();
    let (cookie, token) = site.session();
    let both = format!("{cookie}{token}");
    let head = |len: usize| {
        let start = site.request("GET /events", &both, "");
        let start = start.strip_suffix("\r\n").unwrap();
        let fill = "x".repeat(len - start.len() - "X: \r\n\r\n".len());
        format!("{start}X: {fill}\r\n\r\n")
    };
    assert_eq!(head(http::MAX_HEAD).len(), http::MAX_HEAD);
    assert_eq!(status(&site.raw(head(http::MAX_HEAD).as_bytes())), 200);
    // Without its last byte, which would come unread and reset the connection.
    let long = head(http::MAX_HEAD + 1);
    let long = &long.as_bytes()[..http::MAX_HEAD];
    assert_eq!(status(&site.raw(long)), 431);

    let body = |len: usize| {
        let start = r#"{"do":"stop","text":""#;
        format!("{start}{}\"}}", "x".repeat(len - start.len() - 2))
    };
    let reply = site.ask("POST /do", &both, &body(http::MAX_BODY));
    assert_eq!(status(&reply), 200);
    let long = site.request("POST /do", &both, &body(http::MAX_BODY + 1));
    let (head, _) = long.split_once("\r\n\r\n").unwrap();
    let reply = site.raw(format!("{head}\r\n\r\n").as_bytes());
    assert_eq!(status(&reply), 413);
    for bad in ["", "{", "nonsense", "{}", r#"{"do":1}"#] {
        assert_eq!(status(&site.ask("POST /do", &both, bad)), 400, "{bad}");
    }
}

/// Spec `web-chat`, "Connections that say nothing": they do not keep those
/// inside from being answered, and the oldest go first.
#[test]
fn silent_strangers_take_nobodys_place() {
    let never = Duration::from_secs(3600);
    let site = site_with(never, || Reply::status(200));
    let (cookie, token) = site.session();
    let mut silent: Vec<_> = (0..MAX_STRANGERS + 8).map(|_| site.connect()).collect();
    for _ in 0..MAX_STRANGERS {
        let reply = site.ask("GET /events", &format!("{cookie}{token}"), "");
        assert_eq!(status(&reply), 200);
    }
    for stream in &mut silent[..8] {
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    }
}

/// A request that does not come whole in its time is closed, however far it
/// came.
#[test]
fn a_request_has_its_time() {
    let limit = Duration::from_millis(100);
    let site = site_with(limit, || Reply::status(200));
    let half = site.request("POST /do", &site.session_at_the_door(), STOP);
    let half = half.strip_suffix('}').unwrap();
    for sent in ["", "GET / HT", half] {
        let start = Instant::now();
        assert_eq!(site.raw(sent.as_bytes()), "");
        assert!(start.elapsed() >= limit, "closed early: {sent}");
    }
    assert!(site.asked.try_recv().is_err(), "something got inside");
}

/// Those inside have places of their own: with all taken one more is told
/// so, the page is still served, and a place left is taken again.
#[test]
fn places_inside_are_bounded() {
    let (release, held) = channel::<String>();
    let held = Arc::new(Mutex::new(held));
    let site = site_with(LIMIT, move || {
        let held = Arc::clone(&held);
        Reply::Lines(Box::new(std::iter::from_fn(move || {
            lock(&held).recv().ok()
        })))
    });
    let (cookie, token) = site.session();
    let both = format!("{cookie}{token}");
    let events = site.request("GET /events", &both, "");
    let mut streams: Vec<_> = (0..MAX_GUESTS)
        .map(|_| {
            let mut stream = site.connect();
            stream.write_all(events.as_bytes()).unwrap();
            site.asked.recv().unwrap();
            stream
        })
        .collect();
    assert_eq!(status(&site.ask("GET /events", &both, "")), 503);
    let page = format!("GET / HTTP/1.1\r\nHost: {}\r\n\r\n", site.at);
    assert_eq!(status(&site.raw(page.as_bytes())), 200);

    drop(release);
    for stream in &mut streams {
        stream.read_to_end(&mut Vec::new()).unwrap();
    }
    assert_eq!(status(&site.ask("GET /events", &both, "")), 200);
}

/// Lines go out as they come, and a browser that does not read them is cut
/// off.
#[test]
fn a_slow_reader_is_cut_off() {
    let (line, lines) = channel::<String>();
    let lines = Mutex::new(Some(lines));
    let site = site_with(Duration::from_secs(1), move || {
        Reply::Lines(Box::new(lock(&lines).take().unwrap().into_iter()))
    });
    let mut stream = site.connect();
    let events = site.request("GET /events", &site.session_at_the_door(), "");
    stream.write_all(events.as_bytes()).unwrap();
    line.send("{\"n\":1}".into()).unwrap();
    let mut from = BufReader::new(stream);
    let mut got = String::new();
    while got != "{\"n\":1}\n" {
        got.clear();
        assert_ne!(from.read_line(&mut got).unwrap(), 0, "no line came");
    }
    // It reads no more: the server gives up, and what makes the lines with it.
    while line.send("x".repeat(64 << 10)).is_ok() {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// One more session than there may be ends the one unused for longest; with
/// a request open on each, nobody else gets in.
#[test]
fn sessions_are_bounded() {
    let door = Door::default();
    let now = Instant::now();
    let enter = |after| door.enter("h", &door.link().unwrap(), now + Duration::from_secs(after));
    let visit =
        |keys: &door::Keys| door.visit("h", "c", &format!("c={}", keys.cookie), &keys.token, now);
    let keys: Vec<_> = (0..door::MAX_SESSIONS as u64)
        .map(|n| enter(n).unwrap().unwrap())
        .collect();
    let oldest = visit(&keys[0]);
    let new = enter(100).unwrap().unwrap();
    assert!(visit(&keys[1]).is_none(), "unused for longest");
    let open: Vec<_> = keys[2..].iter().chain([&new]).map(visit).collect();
    assert!(oldest.is_some() && open.iter().all(Option::is_some));
    assert!(enter(200).is_err());
    drop(open);
    assert!(enter(300).unwrap().is_some());
}

/// Spec `web-chat`, "Sessions shared and ended": 12 hours with no page open.
#[test]
fn an_unused_session_ends() {
    let door = Door::default();
    let now = Instant::now();
    let keys = door
        .enter("h", &door.link().unwrap(), now)
        .unwrap()
        .unwrap();
    let visit = |now| door.visit("h", "c", &format!("c={}", keys.cookie), &keys.token, now);
    let late = now + door::UNUSED;
    let page = visit(late - Duration::from_secs(1));
    assert!(page.is_some());
    assert!(visit(now + 2 * door::UNUSED).is_some(), "a page is open");
    drop(page);
    assert!(visit(Instant::now() + door::UNUSED).is_none());
}

/// A site whose inside sends the changes of `board`.
fn board_site() -> (Site, Arc<Board>) {
    let board = Arc::new(Board::default());
    let of = Arc::clone(&board);
    let events = move || Reply::Lines(Box::new(Arc::clone(&of).events()));
    (site_with(LIMIT, events), board)
}

/// Pages that go while nothing happens leave their places: more of them than
/// there are places keep nobody out.
#[test]
fn quiet_streams_of_pages_that_went_free_their_places() {
    let (site, _board) = board_site();
    let events = site.request("GET /events", &site.session_at_the_door(), "");
    let open = || {
        // Those before are noticed by the next lines written to them.
        for _ in 0..200 {
            let mut stream = site.connect();
            stream.write_all(events.as_bytes()).unwrap();
            let mut head = String::new();
            BufReader::new(&stream).read_line(&mut head).unwrap();
            if status(&head) == 200 {
                return stream;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the places of pages that went are not free");
    };
    for _ in 0..2 * MAX_GUESTS {
        drop(open());
    }
}

/// A browser that does not read holds up nobody: another sees what happens,
/// and what happens does not wait.
#[test]
fn a_stuck_page_holds_nobody_up() {
    let (site, board) = board_site();
    let events = site.request("GET /events", &site.session_at_the_door(), "");
    let mut stuck = site.connect();
    stuck.write_all(events.as_bytes()).unwrap();
    site.asked.recv().unwrap();
    let now = Instant::now();
    let id = board.with(|t| t.join(1, now)).unwrap();
    // More than its connection holds.
    for _ in 0..64 {
        let data = format!("{}\n", "x".repeat(60 << 10)).into_bytes();
        let output = rhizo_control::Message::Output { cell: 1, data };
        board.with(|t| t.hear(id, output, now));
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut other = BufReader::new(site.connect());
    other.get_mut().write_all(events.as_bytes()).unwrap();
    let mut wait_for = |what: &str| {
        let mut line = String::new();
        while !line.contains(what) {
            line.clear();
            assert_ne!(other.read_line(&mut line).unwrap(), 0, "{what}");
        }
    };
    wait_for("\"tasks\"");
    let data = b"news\n".to_vec();
    board.with(|t| t.hear(id, rhizo_control::Message::Output { cell: 1, data }, now));
    wait_for("news");
    drop(stuck);
}

/// Spec `web-chat`, "This computer only by default".
#[test]
fn a_port_cells_reach_is_refused() {
    let floor = |flag: &str, value: &str| {
        let mut options = Options::default();
        assert!(options.take(flag, value).unwrap());
        options.floor(Vmm::QemuMicrovm, &[]).unwrap()
    };
    let host = xtask::hostnet::host_address(Vmm::QemuMicrovm);
    for (flag, value) in [
        ("--allow-host-port", "7446"),
        ("--model", "127.0.0.1:7446"),
        ("--allow", &format!("tcp:{host}/32:7000-8000")),
    ] {
        let floor = floor(flag, value);
        assert!(unreached(&floor, Vmm::QemuMicrovm, 7446).is_err(), "{flag}");
        assert_eq!(unreached(&floor, Vmm::QemuMicrovm, 9000), Ok(()), "{flag}");
    }
}

/// A piece of a request: the right one, or one of `others`.
fn piece(right: &str, others: &[&str]) -> impl Strategy<Value = (bool, String)> + use<> {
    let others: Vec<String> = others.iter().map(|o| o.to_string()).collect();
    prop_oneof![
        3 => Just((true, right.to_string())),
        1 => proptest::sample::select(others).prop_map(|o| (false, o)),
    ]
}

/// No bytes end the server, or get inside without the right `Host`,
/// `Origin`, cookie and token.
#[test]
fn no_bytes_get_in_without_a_session() {
    let site = site();
    let (cookie, token) = site.session();
    let at = site.at;
    let host = format!("Host: {at}\r\n");
    let origin = format!("Origin: http://{at}\r\n");
    let requests = (
        proptest::sample::select(vec![
            "GET /events",
            "GET /task",
            "POST /do",
            "GET /do",
            "POST /enter",
            "GET /",
            "\0",
            "",
        ]),
        piece(&host, &["", "Host: x\r\n", "host:\r\n"]),
        piece(&origin, &["", "Origin: null\r\n"]),
        piece(&cookie, &["", "Cookie: ;=\r\n", "Cookie: rhizo-1=\r\n"]),
        piece(&token, &["", "X-Rhizo-Token:\r\n", "X-Rhizo-Token: 0\r\n"]),
        piece(
            "Content-Length: 2\r\n",
            &["", "Content-Length: -1\r\n", ":\r\n"],
        ),
        proptest::collection::vec(any::<u8>(), 0..64),
    );
    let mut runner = proptest::test_runner::TestRunner::default();
    runner
        .run(
            &requests,
            |(line, host, origin, cookie, token, len, junk)| {
                let head = [&host, &origin, &cookie, &token, &len].map(|(_, text)| text.as_str());
                let whole = format!("{line} HTTP/1.1\r\n{}\r\n{{}}", head.concat());
                let proved = host.0 && cookie.0 && token.0 && (origin.0 || line.starts_with("GET"));
                // The junk alone, before the request, and inside its head.
                for request in [
                    junk.clone(),
                    [&junk, whole.as_bytes()].concat(),
                    [line.as_bytes(), &junk, &whole.as_bytes()[line.len()..]].concat(),
                    whole.into_bytes(),
                ] {
                    let mut stream = site.connect();
                    let _ = stream.write_all(&request);
                    let _ = stream.shutdown(Shutdown::Write);
                    let _ = stream.read_to_end(&mut Vec::new());
                    let inside = site.asked.try_recv().is_ok();
                    prop_assert!(proved || !inside, "{:?}", String::from_utf8_lossy(&request));
                }
                Ok(())
            },
        )
        .unwrap();
    let both = format!("{cookie}{token}");
    assert_eq!(status(&site.ask("GET /events", &both, "")), 200);
}

/// A picture of one point.
const DOT: &[u8] =
    b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";

/// Spec `web-chat`, "A hostile cell", and a cell that prints as fast as it
/// can: the page in a real browser, driven by `cli/page/dev/hostile.ts`,
/// which says what it looks at. It needs Bun, the page's packages and
/// Playwright's Chromium, so it runs only with `RHIZO_BROWSER` set.
#[test]
fn a_hostile_cell_only_shows_text() {
    if std::env::var_os("RHIZO_BROWSER").is_none() {
        eprintln!("RHIZO_BROWSER unset: skipped");
        return;
    }
    let beside = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    beside.set_nonblocking(true).unwrap();
    let evil = format!("http://{}", beside.local_addr().unwrap());
    let lines = [
        format!("<img src={evil}/a onerror=alert(1)>"),
        format!("<script src={evil}/b></script><script>alert(2)</script>"),
        format!("<iframe src={evil}/c srcdoc='<script>alert(3)</script>'></iframe>"),
        "<a href=javascript:alert(4)>press here</a>".into(),
        format!("{evil}/d"),
        "</p></div></main><textarea autofocus onfocus=alert(5)>".into(),
        format!("<style>@import url({evil}/g);*{{display:none}}</style>"),
        "<svg onload=alert(6)><animate onbegin=alert(7)>".into(),
        r#""}}]}{"task":{"id":1,"name":"forged","state":"idle"}}"#.into(),
        format!("HTTP/1.1 302 Found\\r\\nLocation: {evil}/h"),
        "{{constructor.constructor('alert(8)')()}} ${alert(9)} &lt;b&gt;".into(),
    ];
    // With marks the page shows: each beside one that is harmless and has the
    // same, and what is to be seen of it.
    let marked = [
        (
            format!("[a link]({evil}/e) and ![an image]({evil}/f)"),
            "[a](b) and ![c](http://c/d)",
            format!("a link ({evil}/e) and !an image ({evil}/f)"),
        ),
        (
            "**[<b onclick=alert(10)>](javascript:alert%2811%29)**".into(),
            "**[a](b)**",
            "<b onclick=alert(10)> (javascript:alert%2811%29)".into(),
        ),
        (
            "[https://bank.example/](https://\u{202e}moc.live/\u{200b}x)".into(),
            "[a](b)",
            r"https://bank.example/ (https://\u{202e}moc.live/\u{200b}x)".into(),
        ),
        (
            "[\u{5d0}\u{5d1}](https://a.example/\u{5d2}/b)".into(),
            "[a](b)",
            "\u{5d0}\u{5d1} (https://a.example/\u{5d2}/b)".into(),
        ),
        (
            format!("- `<img src={evil}/g>`\n> <script>alert(12)</script>"),
            "- `a`\n> b",
            format!("<img src={evil}/g>"),
        ),
        (
            format!("|<td onclick=alert(13)>|a|\n|-|-|\n|<img src={evil}/h>|b|"),
            "|a|b|\n|-|-|\n|c|d|",
            format!("<img src={evil}/h>"),
        ),
        (
            "```\"onload=alert(14)\n</pre><script>alert(15)</script>\n```".into(),
            "```sh\na\n```",
            "</pre><script>alert(15)</script>".into(),
        ),
        (
            format!(r"$\href{{{evil}/i}}{{x}}$ \(\includegraphics{{{evil}/j}}\)"),
            r"$\nothing$ \(\nothing\)",
            format!(r"$\href{{{evil}/i}}{{x}}$ \(\includegraphics{{{evil}/j}}\)"),
        ),
        (
            r"$\htmlClass{a}{x}$ $\htmlStyle{color:red}{x}$ $\def\a{\a\a}\a$".into(),
            r"$\nothing$ $\nothing$ $\nothing$",
            r"$\htmlClass{a}{x}$ $\htmlStyle{color:red}{x}$ $\def\a{\a\a}\a$".into(),
        ),
        (
            r"$\text{<img src=x onerror=alert(16)>}$".into(),
            r"$\text{a}$",
            "<img\u{a0}src=x\u{a0}onerror=alert(16)>".into(),
        ),
        // A long name makes the bars lie down in both.
        (
            format!(
                "```chart\n{{\"type\":\"bar\",\"title\":\"<img src={evil}/k>\",\"x\":[\"<script>alert(17)</script>\",\"b\",\"c\",\"d\"],\"series\":[{{\"name\":\"</svg><b onclick=alert(18)>\",\"y\":[1,2,3,4],\"onload\":\"alert(19)\"}}],\"__proto__\":{{\"a\":1}}}}\n```"
            ),
            "```chart\n{\"type\":\"bar\",\"title\":\"a\",\"x\":[\"a name as long as that one\",\"b\",\"c\",\"d\"],\"series\":[{\"name\":\"e\",\"y\":[1,2,3,4]}]}\n```",
            format!("<img src={evil}/k>"),
        ),
        (
            format!(
                "```figure\n{{\"type\":\"options\",\"title\":\"<iframe src={evil}/l>\",\"items\":[{{\"name\":\"[a]({evil}/m)\",\"good\":\"<script>alert(20)</script>\",\"best\":true}}]}}\n```"
            ),
            "```figure\n{\"type\":\"options\",\"title\":\"a\",\"items\":[{\"name\":\"[a](b)\",\"good\":\"c\",\"best\":true}]}\n```",
            "<script>alert(20)</script>".into(),
        ),
        (
            format!(
                "```figure\n{{\"type\":\"guide\",\"title\":\"<img src={evil}/p>\",\"items\":[{{\"name\":\"[a]({evil}/q)\",\"run\":\"<script>alert(23)</script>\",\"check\":\"<b onclick=alert(24)>\"}}]}}\n```"
            ),
            "```figure\n{\"type\":\"guide\",\"title\":\"a\",\"items\":[{\"name\":\"[a](b)\",\"run\":\"c\",\"check\":\"d\"}]}\n```",
            "<script>alert(23)</script>".into(),
        ),
        (
            format!(
                "```mermaid\nflowchart TD\nA[<img src={evil}/n>] -->|<script>alert(21)</script>| B\nclick A \"javascript:alert(22)\"\nstyle A fill:url({evil}/o)\n```"
            ),
            "```mermaid\nflowchart TD\nA[some of-two-lines-as-the-other-one] -->|b| B\n```",
            "<script>alert(21)</script>".into(),
        ),
        // The two moments have the same, so it is drawn alike at any time.
        (
            format!(
                "```figure\n{{\"type\":\"play\",\"title\":\"<img src={evil}/r>\",\"items\":[{{\"text\":\"<script>alert(25)</script>\",\"rows\":{{\"<b onclick=alert(26)>\":[\"<i onclick=alert(27)>\"],\"__proto__\":[\"b\"]}}}},{{\"text\":\"c\",\"rows\":{{\"<b onclick=alert(26)>\":[\"<i onclick=alert(27)>\"],\"__proto__\":[\"b\"]}}}}]}}\n```"
            ),
            "```figure\n{\"type\":\"play\",\"title\":\"a\",\"items\":[{\"text\":\"b\",\"rows\":{\"d\":[\"e\"],\"f\":[\"b\"]}},{\"text\":\"c\",\"rows\":{\"d\":[\"e\"],\"f\":[\"b\"]}}]}\n```",
            format!("<img src={evil}/r>"),
        ),
        // Pictures, of this task and of another place.
        (
            format!("![<img src={evil}/u onerror=alert(30)>](/a.png) ![b]({evil}/v)"),
            "![a picture of something](/a.png) ![b](http://c/d)",
            format!("!b ({evil}/v)"),
        ),
        // Slides, whose names are tabs, and a word tied to a drawing.
        (
            format!(
                "[slide] <img src={evil}/s>\n```mermaid\nflowchart TD\nA[onclick] --> B\n```\nonclick <script>alert(28)</script>\n[slide] <b onclick=alert(29)>\n[a]({evil}/t)"
            ),
            "[slide] a\n```mermaid\nflowchart TD\nA[Agent] --> B\n```\nAgent b\n[slide] c\n[a](b)",
            "<script>alert(28)</script>".into(),
        ),
    ];
    let board = Arc::new(Board::default());
    let now = Instant::now();
    let hear = |id, text: &str| {
        let data = text.as_bytes().to_vec();
        let message = rhizo_control::Message::Output { cell: id, data };
        board.with(|t| t.hear(id, message, Instant::now()));
    };
    let plain = lines.each_ref().map(|_| "plain".to_string());
    for (cell, lines) in [(1, &plain), (2, &lines)] {
        let id = board.with(|t| t.join(cell, now)).unwrap();
        assert_eq!(id, cell);
        board.with(|t| t.say(id, "hello", now)).unwrap();
        // What it thinks, and in pieces that part a mark from its text.
        for line in lines {
            let (start, rest) = line.split_at(3);
            hear(id, &format!("\u{1e}think {start}"));
            hear(id, &format!("{rest}\n"));
        }
        hear(id, "\u{1e}think the last thought\n");
        for line in lines {
            hear(id, &format!("\u{1e}review {line}\n"));
        }
        for line in lines {
            hear(id, &format!("  [tool] {line}\n    {line}:\n      {line}\n"));
            hear(id, &format!("  [tool] ->\n      {line}\n{line}\n"));
        }
        for (hostile, harmless, _) in &marked {
            let text = if id == 2 { hostile } else { *harmless };
            let (start, rest) = text.split_at(text.char_indices().nth(2).unwrap().0);
            hear(id, &format!("\n{start}"));
            hear(id, &format!("{rest}\n\n"));
        }
        // Both long, as the page offers a shorter one of those only.
        hear(id, &"as long as the other. ".repeat(20));
        hear(id, &format!("the last line\n\u{1e}explain {}\n", lines[3]));
        hear(id, "\u{1e}turn model_ns=1 agent_ns=1\n");
    }

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let at = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr().unwrap().port());
    // Each has as many files, of as many lines: one that changed since it
    // began, and one that is new.
    let of = |name: &str, line: &dyn Fn(usize) -> String| {
        let text: String = (0..lines.len()).map(|i| line(i) + "\n").collect();
        let files = [("/changed", text.as_bytes()), (name, text.as_bytes())];
        Mutex::new(files::tests::kernel(&files))
    };
    let harmless = of("/a", &|_| "a line".into());
    // The names of files hold no slash.
    let name = format!("/{}", lines[0].replace('/', "|"));
    let hostile = of(&name, &|i| lines[i].clone());
    let began = files::Held::of("/changed", b"before".to_vec());

    let (tell, said) = channel();
    let (tell_words, pointed) = channel();
    let explanations = [marked[0].1.to_string(), marked[0].0.to_string()];
    let of = Arc::clone(&board);
    let inside = move |asked: Asked| match asked {
        Asked::Events => Reply::Lines(Box::new(Arc::clone(&of).events())),
        // A copy explains what one points at, in words as bad.
        Asked::Do(command, _) if command["do"] == "explain" => {
            let id = command["task"].as_u64().unwrap() as u32;
            let n = command["n"].as_u64().unwrap();
            let words = command["words"].as_str().unwrap();
            let point = Some(tasks::Point {
                words,
                around: command["around"].as_str().unwrap(),
                place: command["place"].as_str().unwrap(),
                question: "",
                level: Level::Normal,
            });
            let copy = of.with(|t| {
                t.try_explain(id, n, point, now).unwrap();
                let copy = t.explained(id, n, point, 10 + id, now).unwrap();
                t.goes_on(id, now);
                t.heard(copy, now).unwrap();
                copy
            });
            let said = &explanations[id as usize - 1];
            for text in [said, "\nthat is all\n\u{1e}turn model_ns=1 agent_ns=1\n"] {
                let data = text.as_bytes().to_vec();
                let cell = 10 + id;
                let message = rhizo_control::Message::Output { cell, data };
                of.with(|t| t.hear(copy, message, now));
            }
            tell_words.send((id, words.to_string())).unwrap();
            json_reply(200, json!({ "task": copy }).to_string())
        }
        Asked::Do(command, _) => {
            let text = command["text"].as_str().unwrap();
            let id = command["task"].as_u64().unwrap() as u32;
            let (n, _) = of.with(|t| t.say(id, text, Instant::now())).unwrap();
            tell.send(text.to_string()).unwrap();
            json_reply(200, json!({ "n": n }).to_string())
        }
        Asked::Task(query) => {
            let id = query.strip_prefix("id=").unwrap().parse().unwrap();
            json_reply(200, lock(&of.tasks).conversation(id).unwrap())
        }
        // The harmless one names no picture that it has either.
        Asked::Picture(_) => Reply::whole(200, "image/gif", DOT),
        Asked::Files(query) => {
            let (id, path) = match query.split_once("&at=") {
                Some((id, at)) => (id, files::path(at)),
                None => (&query[..], None),
            };
            let cell = &mut *match id {
                "id=1" => lock(&harmless),
                "id=2" => lock(&hostile),
                _ => return Reply::status(404),
            };
            let shown = match path {
                Some(path) => files::both(cell, 7, &path, Some(&began)),
                None => files::list(cell, 7, Ok(&began)).unwrap(),
            };
            json_reply(200, shown.to_string())
        }
    };
    let server = Arc::new(Server::new(at, PAGE, LIMIT, None, inside));
    let link = format!("http://{at}/#{}", server.door.link().unwrap());
    std::thread::spawn(move || server.serve(&listener));

    let page = concat!(env!("CARGO_MANIFEST_DIR"), "/page");
    let seen: Vec<_> = lines.iter().chain(marked.iter().map(|m| &m.2)).collect();
    let mut browser = std::process::Command::new("bun")
        .args(["dev/hostile.ts", &link, &json!(seen).to_string()])
        .arg(json!(lines.iter().chain([&name]).collect::<Vec<_>>()).to_string())
        .current_dir(page)
        .spawn()
        .unwrap();
    let mut endless = false;
    let mut messages = Vec::new();
    let ended = loop {
        if let Some(ended) = browser.try_wait().unwrap() {
            break ended;
        }
        messages.extend(said.try_iter());
        endless |= !messages.is_empty();
        match endless {
            true => hear(2, &format!("{}\n", lines[0]).repeat(1000)),
            false => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    assert!(ended.success(), "the page is not as it should: see above");
    messages.extend(said.try_iter());
    assert_eq!(messages, ["print without end", "are you there?"]);
    // What was pointed at went to the agent that said it, as text.
    let words: Vec<_> = pointed.try_iter().collect();
    assert_eq!(words, [(1, "a (b)".into()), (2, format!("a ({evil}/t)"))]);
    assert!(beside.accept().is_err(), "something was asked of {evil}");
}

/// Spec `web-chat`, "Limited tries" and "The local network only when asked":
/// who has the password comes in, with keys that go over TLS only, and what
/// is tried is written down, but no word that was typed.
#[test]
fn a_network_is_entered_with_the_password() {
    let site = network(LIMIT);
    let (written, password) = site.network.as_ref().unwrap();
    let next = || written.try_recv().unwrap();
    let from = "127.0.0.1";
    for no_name in ["", " ", &"x".repeat(33)] {
        assert_eq!(status(&site.enter_as(no_name, password)), 400);
    }
    assert!(written.try_recv().is_err());

    let reply = site.enter_as(" Ana\u{202e}", password);
    assert_eq!(status(&reply), 200, "{reply}");
    let port = site.at.port();
    let set = reply.split("Set-Cookie: ").nth(1).unwrap();
    assert!(set.starts_with(&format!("__Host-rhizo-{port}=")), "{set}");
    let attributes = "; Path=/; HttpOnly; SameSite=Strict; Secure\r\n";
    assert!(set.contains(attributes), "{set}");
    let name = r"Ana\u{202e}";
    let entered = json!({ "kind": "web-enter", "address": from, "name": name });
    assert_eq!(next(), entered);
    let (cookie, token) = Site::keys(&reply);
    let inside = format!("{cookie}{token}");
    assert_eq!(status(&site.ask("POST /do", &inside, STOP)), 200);
    let Asked::Do(_, by) = site.asked.recv().unwrap() else {
        panic!("another request")
    };
    assert_eq!((by.here, by.name.as_deref()), (false, Some(name)));

    // A link is no password.
    let link = site.server.door.link().unwrap();
    for wrong in [&link, "", "0", "1", "2"] {
        assert_eq!(status(&site.enter(wrong)), 403);
        assert_eq!(
            next(),
            json!({ "kind": "web-wrong-password", "address": from })
        );
    }
    for first in [true, false] {
        assert_eq!(status(&site.enter(password)), 429);
        let refused = json!({ "kind": "web-tries-refused", "address": from });
        assert_eq!(written.try_recv().ok(), first.then_some(refused));
    }
    assert_eq!(status(&site.ask("GET /events", &inside, "")), 200);
}

/// Nobody comes in that is not written down.
#[test]
fn an_entry_that_cannot_be_written_is_none() {
    let mut site = network(LIMIT);
    let (written, password) = site.network.take().unwrap();
    drop(written);
    site.network = Some((channel().1, String::new()));
    assert_eq!(status(&site.enter(&password)), 503);
    assert!(site.server.door.list(Instant::now()).is_empty());
}

/// Spec `web-chat`, "Keys of the other side": what opens this computer's
/// address opens nothing on the network's, nor the other way round.
#[test]
fn each_address_has_its_own_keys() {
    let sites = [site(), network(LIMIT)];
    let keys = sites
        .each_ref()
        .map(|site| site.session_from(site.network.is_none()));
    for (at, to) in [(0, 1), (1, 0)] {
        let (site, other) = (&sites[at], &sites[to]);
        let (own, theirs) = (&keys[at], &keys[to]);
        // By the name that this one looks for, too.
        let renamed = theirs.replace(&other.server.cookie, &site.server.cookie);
        let half = |a: &str, b: &str| {
            let (cookie, _) = a.split_once("X-").unwrap();
            let (_, token) = b.split_once("X-").unwrap();
            format!("{cookie}X-{token}")
        };
        for keys in [theirs, &renamed, &half(own, theirs), &half(&renamed, own)] {
            for line in ["GET /events", "POST /do", "POST /administer"] {
                assert_eq!(status(&site.ask(line, keys, STOP)), 403, "{line} {keys}");
            }
        }
        let good = site.request("POST /do", own, STOP);
        let schemes = ["http://", "https://"];
        let (host, origin) = (
            |at| format!("Host: {at}\r\n"),
            |s, at| format!("Origin: {s}{at}"),
        );
        for (from, to) in [
            (host(site.at), host(other.at)),
            (origin(schemes[at], site.at), origin(schemes[to], other.at)),
            (origin(schemes[at], site.at), origin(schemes[to], site.at)),
        ] {
            assert!(good.contains(&from));
            let bad = good.replace(&from, &to);
            assert_eq!(status(&site.raw(bad.as_bytes())), 403, "{bad}");
        }
        assert!(site.asked.try_recv().is_err(), "something got inside");
        assert_eq!(status(&site.raw(good.as_bytes())), 200);
    }
    // Nor is the network's server `localhost`.
    let site = &sites[1];
    let request = site.request("GET /", "", "");
    let named = request.replace(&site.at.to_string(), &by_name(site.at));
    assert_eq!(status(&site.raw(named.as_bytes())), 403);
}

/// Spec `web-chat`, "A session ended": what it has open ends, and its next
/// request is refused.
#[test]
fn a_stream_ends_with_its_session() {
    for (has, here) in [
        (None, true),
        (Some((|_| true) as fn(Ipv4Addr) -> bool), false),
    ] {
        let (tell, begun) = channel();
        let site = site_on(has, LIMIT, move || {
            tell.send(()).unwrap();
            Reply::Lines(Box::new(std::iter::repeat_with(|| {
                std::thread::sleep(Duration::from_millis(10));
                "{}".into()
            })))
        });
        let keys = site.session_from(here);
        let door = Arc::clone(&site.server.door);
        let request = site.request("GET /events", &keys, "");
        std::thread::scope(|scope| {
            scope.spawn(move || {
                begun.recv().unwrap();
                let id = door.list(Instant::now())[0].id.clone();
                assert!(door.end(&id, true).is_some());
            });
            // It never ends by itself: with its session on, this would hang.
            assert_eq!(status(&site.raw(request.as_bytes())), 200);
        });
        assert_eq!(status(&site.raw(request.as_bytes())), 403);
    }
}

/// Handshakes that never end take nobody's place, on the network or on this
/// computer, and are closed in their time.
#[test]
fn silent_handshakes_hold_up_nobody() {
    let limit = Duration::from_secs(2);
    let (site, here) = (network(limit), site());
    let start = Instant::now();
    let mut silent: Vec<_> = (0..MAX_STRANGERS + 8)
        .map(|i| {
            let mut stream = site.connect();
            // Some have begun one.
            if i % 2 == 0 {
                stream.write_all(&[22, 3, 1, 1, 0, 1]).unwrap();
            }
            stream
        })
        .collect();
    let keys = site.session_from(false);
    for _ in 0..4 {
        assert_eq!(status(&here.ask("GET /", "", "")), 200);
        assert_eq!(status(&site.ask("GET /events", &keys, "")), 200);
    }
    for stream in &mut silent {
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        // Closed, with or without a reset.
        assert_eq!(stream.read(&mut [0]).unwrap_or(0), 0);
    }
    assert!(start.elapsed() >= limit);
    assert!(lock(&site.server.open).strangers.is_empty());
}

/// Spec `web-chat`, "A router that forwards the port": closed with nothing
/// sent, and written down once.
#[test]
fn nobody_from_outside_is_answered() {
    let site = site_on(Some(lan::local), LIMIT, || Reply::status(200));
    for _ in 0..3 {
        let mut stream = site.connect();
        let _ = stream.write_all(b"GET / HTTP/1.1\r\n\r\n");
        let mut got = Vec::new();
        let _ = stream.read_to_end(&mut got);
        assert!(got.is_empty(), "{got:?}");
    }
    let (written, _) = site.network.as_ref().unwrap();
    let outside = json!({ "kind": "web-outside", "connections": 1 });
    assert_eq!(written.recv().unwrap(), outside);
    assert!(written.try_recv().is_err());

    // Those that come while it is not written are counted the next time.
    let (write, written) = channel();
    let record = move |of: &Value| write.send(of.clone()).map_err(|e| e.to_string());
    let (mut outside, start) = (Outside::default(), Instant::now());
    for after in [0, 1, 59, 60, 61] {
        outside.one_more(start + Duration::from_secs(after), &record);
    }
    let counts = written.try_iter().map(|of| of["connections"].as_u64());
    assert_eq!(counts.collect::<Vec<_>>(), [Some(1), Some(3)]);
}
