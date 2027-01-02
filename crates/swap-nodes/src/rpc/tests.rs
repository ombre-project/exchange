// SPDX-License-Identifier: BSD-3-Clause
//! Servers that answer in every wrong way. Nothing of that may do more than bring an error.

use super::*;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;

const TIMEOUT: Duration = Duration::from_secs(5);

/// A server that gives these answers, one after the other, on as many connections as it takes. An empty answer closes
/// the connection.
pub(crate) struct Fake {
    pub(crate) url: String,
    /// What it was asked: the number of the connection, the headers in small letters, and the body.
    pub(crate) asked: Arc<Mutex<Vec<(usize, String, String)>>>,
}

/// A connection with or without TLS.
trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

impl Fake {
    pub(crate) fn new(answers: Vec<String>) -> Self {
        Self::with(answers, "http", |stream| Box::new(stream))
    }

    /// Makes something of every connection before it answers there.
    fn with(
        answers: Vec<String>,
        scheme: &str,
        accept: impl Fn(TcpStream) -> Box<dyn Stream> + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("{scheme}://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let requests = asked.clone();
        std::thread::spawn(move || {
            let mut answers = answers.into_iter();
            for (number, stream) in listener.incoming().enumerate() {
                let mut reader = BufReader::new(accept(stream.unwrap()));
                'connection: loop {
                    let (mut head, mut length) = (String::new(), 0);
                    while !head.ends_with("\r\n\r\n") {
                        let begin = head.len();
                        if reader.read_line(&mut head).unwrap_or(0) == 0 {
                            break 'connection;
                        }
                        if let Some(value) = head[begin..].to_lowercase().strip_prefix("content-length:") {
                            length = value.trim().parse().unwrap();
                        }
                    }
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body).unwrap();
                    let body = String::from_utf8(body).unwrap();
                    requests.lock().unwrap().push((number, head.to_lowercase(), body));
                    let Some(answer) = answers.next() else {
                        return;
                    };
                    if answer.is_empty() || reader.get_mut().write_all(answer.as_bytes()).is_err() {
                        break;
                    }
                }
            }
        });
        Self { url, asked }
    }

    fn server(&self, login: Option<Login>) -> Server {
        Server::new(&self.url, "/rpc", login, TIMEOUT).unwrap()
    }
}

pub(crate) fn with_status(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{headers}\r\n{body}",
        body.len()
    )
}

pub(crate) fn ok(body: impl ToString) -> String {
    with_status("200 OK", "", &body.to_string())
}

/// What comes back from one call to a server with this answer.
fn call(answer: String) -> Result<Value, String> {
    let fake = Fake::new(vec![answer]);
    let result = fake.server(None).call("method", json!([1]));
    result.map_err(|failure| NoAnswer::from(failure).0.replace(&fake.url, "URL"))
}

fn batch(answer: String) -> Result<Vec<Value>, String> {
    let fake = Fake::new(vec![answer]);
    let result = fake.server(None).batch(&[("one", json!([])), ("two", json!([]))]);
    result.map_err(|failure| NoAnswer::from(failure).0.replace(&fake.url, "URL"))
}

#[test]
fn a_good_answer_comes_back() {
    let good = json!({"jsonrpc": "2.0", "id": 0, "result": {"a": [1]}});
    assert_eq!(call(ok(&good)), Ok(json!({"a": [1]})));
    assert_eq!(
        call(ok(json!({"id": 0, "result": null, "error": null}))),
        Ok(Value::Null)
    );
    let text = good.to_string();
    let chunks = format!(
        "{:x}\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n",
        10,
        &text[..10],
        text.len() - 10,
        &text[10..]
    );
    let chunked = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{chunks}");
    assert_eq!(call(chunked), Ok(json!({"a": [1]})));

    let fake = Fake::new(vec![ok(&good), ok(&good)]);
    let mut server = fake.server(None);
    server.call("method", json!([1])).unwrap();
    server.call("method", json!([1])).unwrap();
    let asked = fake.asked.lock().unwrap();
    let (first, head, body) = &asked[0];
    assert!(head.starts_with("post /rpc http/1.1\r\n"), "{head}");
    assert!(head.contains("content-type: application/json"), "{head}");
    let body: Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        body,
        json!({"jsonrpc": "2.0", "id": 0, "method": "method", "params": [1]})
    );
    assert_eq!(asked[1].0, *first, "the same connection");
}

#[test]
fn a_bad_answer_is_an_error() {
    let huge = "[".repeat(100_000);
    for (answer, expected) in [
        (
            ok(json!({"id": 1, "result": 1})),
            "this is no answer to the request",
        ),
        (
            ok(json!({"id": "0", "result": 1})),
            "this is no answer to the request",
        ),
        (ok(json!({"id": 0})), "an answer without a result"),
        (ok(json!([])), "this is no answer to the request"),
        (ok(json!(7)), "this is no answer to the request"),
        (ok(""), "no JSON"),
        (ok("<html>"), "no JSON"),
        (ok(huge), "no JSON: recursion limit exceeded"),
        (
            with_status("500 Internal Server Error", "", "{}"),
            "HTTP status 500",
        ),
        (with_status("401 Unauthorized", "", ""), "HTTP status 401"),
        (with_status("429 Too Many Requests", "", ""), "HTTP status 429"),
        (String::new(), "Peer disconnected"),
        ("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"id\"".into(), ""),
        ("nonsense\r\n\r\n".into(), ""),
    ] {
        let error = call(answer).unwrap_err();
        assert!(
            error.starts_with("URL: ") && error.contains(expected),
            "{expected}: {error}"
        );
    }
    // The server itself says what is wrong. Nothing in its text can do something to a terminal.
    let error = json!({"id": 0, "error": {"code": -32000, "message": "\u{1b}[31mtoo\nlow"}});
    assert_eq!(call(ok(error)), Err("URL: [31mtoolow (-32000)".into()));
    // Some servers also refuse a request with the status, but not if it is only too much at the moment.
    let error = json!({"id": 0, "error": {"code": -32600, "message": "too many blocks"}}).to_string();
    let refused = |status| call(with_status(status, "", &error)).unwrap_err();
    assert_eq!(refused("400 Bad Request"), "URL: too many blocks (-32600)");
    assert_eq!(
        refused("429 Too Many Requests"),
        "URL: HTTP status 429 Too Many Requests"
    );
    let result = json!({"id": 0, "result": 1}).to_string();
    let wrong = call(with_status("400 Bad Request", "", &result)).unwrap_err();
    assert_eq!(wrong, "URL: HTTP status 400 Bad Request (0)");
    let error = json!({"id": 0, "error": {"message": "x".repeat(1000)}});
    assert_eq!(call(ok(error)).unwrap_err().len(), "URL:  (0)".len() + 300);
}

#[test]
fn an_answer_that_is_too_long_is_cut_off() {
    let long = |length: usize| ok(format!("{{\"id\":0,\"result\":\"{}\"}}", "x".repeat(length)));
    let limit = LARGEST_ANSWER as usize;
    assert!(call(long(limit - 100)).is_ok());
    assert!(call(long(limit)).unwrap_err().contains("limit"));
}

#[test]
fn nobody_is_sent_to_another_server() {
    let other = Fake::new(vec![ok(json!({"id": 0, "result": 1}))]);
    let location = format!("Location: {}\r\n", other.url);
    for status in ["301 Moved Permanently", "302 Found", "307 Temporary Redirect"] {
        let error = call(with_status(status, &location, "")).unwrap_err();
        assert!(error.contains(&status[..3]), "{error}");
    }
    assert!(other.asked.lock().unwrap().is_empty());
}

#[test]
fn every_request_of_a_list_needs_its_answer() {
    let one = json!({"id": 0, "result": "a"});
    let two = json!({"id": 1, "result": "b"});
    assert_eq!(batch(ok(json!([one, two]))), Ok(vec![json!("a"), json!("b")]));
    assert_eq!(
        batch(ok(json!([two, one]))),
        Ok(vec![json!("a"), json!("b")]),
        "the order does not matter"
    );
    let refused = json!({"id": 1, "error": {"code": 7, "message": "no"}});
    for (answer, expected) in [
        (json!([one]), "not one answer for each request"),
        (json!([one, two, two]), "not one answer for each request"),
        (json!([]), "not one answer for each request"),
        (json!([one, one]), "this is no answer to the request"),
        (json!([two, two]), "this is no answer to the request"),
        (json!([one, {"result": "b"}]), "this is no answer to the request"),
        (json!([one, null]), "this is no answer to the request"),
        (json!([one, refused]), "no (7)"),
        (one.clone(), "no list of answers"),
        (json!("text"), "no list of answers"),
    ] {
        let error = batch(ok(&answer)).unwrap_err();
        assert!(error.contains(expected), "{answer}: {error}");
    }
    // Without requests, there is nothing to send.
    assert_eq!(
        Fake::new(vec![]).server(None).batch(&[]).unwrap(),
        Vec::<Value>::new()
    );
}

#[test]
fn a_server_gets_as_many_requests_at_once_as_it_takes() {
    // This one takes three at most. That is known after the first list, and it stays known.
    let refused = |_: usize| ok(json!({"id": null, "error": {"code": 31, "message": "three at most"}}));
    let answers = |count: usize| {
        let answers = (0..count).map(|id| json!({"id": id, "result": count}));
        ok(Value::Array(answers.collect()))
    };
    let single = |_: usize| ok(json!({"id": 0, "result": 1}));
    let fake = Fake::new(vec![
        refused(10),
        refused(5),
        answers(2),
        answers(2),
        answers(2),
        answers(2),
        answers(2),
        answers(2),
        single(1),
    ]);
    let mut server = fake.server(None);
    let requests: Vec<_> = (0..10).map(|n| ("method", json!([n]))).collect();
    assert_eq!(server.batch(&requests).unwrap(), vec![json!(2); 10]);
    assert_eq!(server.batch(&requests[..3]).unwrap(), [2, 2, 1]);
    let bodies: Vec<Value> = {
        let asked = fake.asked.lock().unwrap();
        asked
            .iter()
            .map(|(_, _, body)| serde_json::from_str(body).unwrap())
            .collect()
    };
    let lengths: Vec<_> = bodies.iter().map(|body| body.as_array().map(Vec::len)).collect();
    let two = Some(2);
    assert_eq!(lengths, [Some(10), Some(5), two, two, two, two, two, two, None]);
    let numbers = bodies[2..7].iter().flat_map(|body| body.as_array().unwrap());
    let numbers: Vec<_> = numbers.map(|request| request["params"][0].clone()).collect();
    assert_eq!(numbers, (0..10).map(|n| json!(n)).collect::<Vec<_>>());

    // This one takes no lists at all. If it refuses a single request, that is an error.
    let error = with_status(
        "400 Bad Request",
        "",
        &json!({"error": {"code": 1, "message": "no"}}).to_string(),
    );
    let fake = Fake::new(vec![refused(2), single(1), single(1), error]);
    let mut server = fake.server(None);
    assert_eq!(server.batch(&requests[..2]).unwrap(), [1, 1]);
    let error = NoAnswer::from(server.batch(&requests[..2]).unwrap_err()).0;
    assert!(error.ends_with("no (1)"), "{error}");

    // Others say it in other ways: with a list that only has the reason, or with nothing but the status.
    let reason = ok(json!([{"id": 0, "error": {"code": 31, "message": "two at most"}}]));
    for refusal in [
        reason,
        with_status("400 Bad Request", "", "no lists"),
        with_status("413 Payload Too Large", "", ""),
    ] {
        let fake = Fake::new(vec![refusal, single(1), single(1)]);
        assert_eq!(fake.server(None).batch(&requests[..2]).unwrap(), [1, 1]);
    }
    // But a server that only does not work now is asked for the same list the next time.
    let fake = Fake::new(vec![with_status("502 Bad Gateway", "", ""), answers(2)]);
    let mut server = fake.server(None);
    assert!(server.batch(&requests[..2]).is_err());
    assert_eq!(server.batch(&requests[..2]).unwrap(), [2, 2]);
}

// ------------------------------------------------------------------------------------------- Other computers

/// A server with TLS. All certificates for the tests belong to the same key, which is no secret.
fn with_tls(certificate: &'static [u8], answers: Vec<String>) -> Fake {
    let key = [
        &b"\x30\x2e\x02\x01\x00\x30\x05\x06\x03\x2b\x65\x70\x04\x22\x04\x20"[..],
        &[2; 32],
    ];
    let key = PrivatePkcs8KeyDer::from(key.concat());
    let certificate = CertificateDer::from_pem_slice(certificate).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key.into())
        .unwrap();
    let config = Arc::new(config);
    Fake::with(answers, "https", move |stream| {
        let connection = ServerConnection::new(config.clone()).unwrap();
        Box::new(StreamOwned::new(connection, stream))
    })
}

const ROOT: &[u8] = include_bytes!("certificates/root.pem");
const GOOD: &[u8] = include_bytes!("certificates/good.pem");

fn trusts(root: &'static [u8]) -> impl FnOnce() -> Result<Vec<Certificate<'static>>, NoAnswer> {
    || Ok(vec![Certificate::from_pem(root).unwrap()])
}

#[test]
fn another_computer_must_prove_who_it_is() {
    let good = || ok(json!({"id": 0, "result": "secret"}));
    let ask = |certificate, root| {
        let fake = with_tls(certificate, vec![good(), good()]);
        let mut server = Server::with_roots(None, &fake.url, "/key", None, TIMEOUT, trusts(root)).unwrap();
        let results = [(); 2].map(|()| server.call("method", json!([])));
        let asked = fake.asked.lock().unwrap().len();
        let result = results.into_iter().collect::<Result<Vec<_>, _>>();
        (result.map_err(|failure| NoAnswer::from(failure).0), asked)
    };
    assert_eq!(ask(GOOD, ROOT), (Ok(vec![json!("secret"); 2]), 2));
    for (certificate, reason) in [
        (
            &include_bytes!("certificates/other-name.pem")[..],
            "not valid for name",
        ),
        (include_bytes!("certificates/expired.pem"), "expired"),
        (include_bytes!("certificates/stranger.pem"), "BadSignature"),
    ] {
        let (result, asked) = ask(certificate, ROOT);
        let error = result.unwrap_err();
        assert!(error.contains(reason), "{reason}: {error}");
        assert_eq!(asked, 0, "{reason}: nothing may be sent to it");
    }
    // The certificate is good, but this computer does not trust the one who has signed it.
    let (result, asked) = ask(GOOD, include_bytes!("certificates/good.pem"));
    assert!(result.is_err() && asked == 0, "{result:?}");
}

/// The names and ports that a proxy was asked for.
type Asked = Arc<Mutex<Vec<(String, u16)>>>;

/// A SOCKS5 proxy that takes every name for this computer, unless it says no. Gives its port and what it was asked for.
fn proxy(refuses: bool) -> (u16, Asked) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = Asked::default();
    let list = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, mut hello, mut head) = (stream.unwrap(), [0; 3], [0; 5]);
            stream.read_exact(&mut hello).unwrap();
            assert_eq!(hello, [5, 1, 0]);
            stream.write_all(&[5, 0]).unwrap();
            stream.read_exact(&mut head).unwrap();
            assert_eq!(head[..4], [5, 1, 0, 3], "the proxy must get the name");
            let mut name = vec![0; head[4].into()];
            stream.read_exact(&mut name).unwrap();
            let mut port = [0; 2];
            stream.read_exact(&mut port).unwrap();
            let port = u16::from_be_bytes(port);
            list.lock()
                .unwrap()
                .push((String::from_utf8(name).unwrap(), port));
            if refuses {
                stream.write_all(&[5, 4, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
                continue;
            }
            let mut other = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
            let (mut from, mut to) = (stream.try_clone().unwrap(), other.try_clone().unwrap());
            std::thread::spawn(move || std::io::copy(&mut from, &mut to));
            std::thread::spawn(move || std::io::copy(&mut other, &mut stream));
        }
    });
    (port, asked)
}

#[test]
fn other_computers_are_reached_through_the_proxy() {
    const EXAMPLE_COM: &[u8] = include_bytes!("certificates/other-name.pem");
    let good = || ok(json!({"id": 0, "result": "secret"}));
    let port_of = |fake: &Fake| fake.url.rsplit(':').next().unwrap().parse::<u16>().unwrap();
    let ask = |proxy: u16, url: &str| {
        let mut server = Server::with_roots(Some(proxy), url, "/key", None, TIMEOUT, trusts(ROOT)).unwrap();
        let result = server.call("method", json!([]));
        result.map_err(|failure| NoAnswer::from(failure).0)
    };
    let fake = with_tls(EXAMPLE_COM, vec![good(), good()]);
    let port = port_of(&fake);
    let url = format!("https://example.com:{port}");
    let (open, asked) = proxy(false);
    assert_eq!(ask(open, &url), Ok(json!("secret")));
    assert_eq!(*asked.lock().unwrap(), [("example.com".to_owned(), port)]);
    let head = fake.asked.lock().unwrap()[0].1.clone();
    assert!(head.starts_with("post /key http/1.1\r\n"), "{head}");
    // The proxy says no, or there is none.
    let (closed, _) = proxy(true);
    let nobody = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    for (proxy, expected) in [(closed, "host unreachable"), (nobody, "onnection refused")] {
        // The second one only looks like this computer.
        for host in ["example.com", "127.0.0.1.example.com"] {
            let error = ask(proxy, &format!("https://{host}:{port}")).unwrap_err();
            let begin = format!("https://{host}:{port} through the proxy at port {proxy}: ");
            assert!(error.starts_with(&begin) && error.contains(expected), "{error}");
        }
    }
    // The proxy can lead to somebody else, but nobody else has the certificate.
    let other = with_tls(GOOD, vec![good()]);
    let error = ask(open, &format!("https://example.com:{}", port_of(&other))).unwrap_err();
    assert!(error.contains("not valid for name"), "{error}");
    assert!(other.asked.lock().unwrap().is_empty());

    // What is on this computer needs no proxy.
    asked.lock().unwrap().clear();
    let here = [with_tls(GOOD, vec![good()]), Fake::new(vec![good()])];
    for fake in &here {
        assert_eq!(ask(open, &fake.url), Ok(json!("secret")), "{}", fake.url);
    }
    assert!(asked.lock().unwrap().is_empty());
}

#[test]
fn the_certificates_of_the_system_are_used() {
    // Whatever they are, nobody has signed the certificate for this test.
    let fake = with_tls(GOOD, vec![ok(json!({"id": 0, "result": 1}))]);
    let error = match Server::new(&fake.url, "", None, TIMEOUT) {
        Ok(mut server) => NoAnswer::from(server.call("method", json!([])).unwrap_err()).0,
        Err(error) => error.0,
    };
    assert!(
        error.contains("UnknownIssuer") || error.contains("ca-certificates"),
        "{error}"
    );
}

#[test]
fn a_key_in_the_url_is_never_shown() {
    let fake = with_tls(GOOD, vec![with_status("500 Oh", "", ""), String::new()]);
    let url = format!("{}/v2/my-secret-key?dkey=another", fake.url);
    let mut server = Server::with_roots(None, &url, "", None, TIMEOUT, trusts(ROOT)).unwrap();
    for _ in 0..2 {
        let error = NoAnswer::from(server.call("method", json!([])).unwrap_err()).0;
        assert!(error.starts_with(&format!("{}: ", fake.url)), "{error}");
        assert!(!error.contains("secret") && !error.contains("dkey"), "{error}");
    }
    let head = fake.asked.lock().unwrap()[0].1.clone();
    assert!(
        head.starts_with("post /v2/my-secret-key?dkey=another http/1.1"),
        "{head}"
    );
    // Not even a URL that is wrong
    let error = Server::new("ftp://host/my-secret-key", "", None, TIMEOUT)
        .err()
        .unwrap()
        .0;
    assert!(error.starts_with("ftp://host: only https://HOST"), "{error}");
}

#[test]
fn only_safe_urls_are_possible() {
    for (url, expected) in [
        ("http://127.0.0.1:1", "http://127.0.0.1:1"),
        ("http://127.0.0.1:65535/path", "http://127.0.0.1:65535"),
        ("https://example.com", "https://example.com"),
        ("https://example.com/", "https://example.com"),
        ("https://example.com:444/key?a=b&c=d", "https://example.com:444"),
        ("https://1.2.3.4/key", "https://1.2.3.4"),
        ("https://[::1]:8/key", "https://[::1]:8"),
    ] {
        assert_eq!(name(url).as_deref(), Some(expected), "{url}");
    }
    for url in [
        "",
        "https",
        "https://",
        "https:///key",
        "example.com",
        "//example.com",
        "http://127.0.0.1",
        "http://127.0.0.1/",
        "http://127.0.0.1:0",
        "http://127.0.0.1:65536",
        "http://127.0.0.1:x",
        "http://127.0.0.2:80",
        "http://localhost:80",
        "http://example.com",
        "http://example.com:80",
        "http://127.0.0.1.example.com:80",
        "http://127.0.0.1:80@example.com",
        "http://127.0.0.1:80@example.com:80",
        "https://user@example.com",
        "https://user:password@example.com",
        "https://example.com#key",
        "https://example.com\\@other.com",
        "https://example.com:0",
        "https://example.com:",
        "https://example.com:0444",
        "https://example.com.",
        "https://Example.com",
        "https://example.com/a b",
        "https://example.com/\u{e9}",
        "HTTPS://example.com",
        "ftp://127.0.0.1:80",
        "file:///etc/passwd",
    ] {
        assert_eq!(name(url), None, "{url}");
    }
}

// ------------------------------------------------------------------------------------------------ The login

fn login() -> Option<Login> {
    Some(Login {
        user: "Mufasa".into(),
        password: Zeroizing::new("Circle Of Life".into()),
    })
}

fn wants_login(nonce: &str) -> String {
    let question = |algorithm| {
        format!(
            "WWW-Authenticate: Digest qop=\"auth\",algorithm={algorithm},realm=\"zoo\",nonce=\"{nonce}\"\r\n"
        )
    };
    with_status(
        "401 Unauthorized",
        &(question("MD5-sess") + &question("MD5")),
        "no",
    )
}

#[test]
fn the_login_is_that_of_the_standard() {
    // The example in RFC 2617, section 3.5
    let nonce = "dcd98b7102dd2f0e8b11d0f600bfb0c093";
    let proof = login()
        .unwrap()
        .proof("GET:/dir/index.html", "testrealm@host.com", nonce, 1, "0a4f113b");
    assert_eq!(proof, "6629fae49393a05397450978507c4ef1");
    // Nobody can guess it twice.
    let [one, two] = [(); 2].map(|()| Login::random().unwrap());
    assert_eq!((one.password.len(), one.password == two.password), (32, false));
}

#[test]
fn only_a_question_for_md5_counts() {
    let asked = |texts: &[String]| {
        let mut headers = HeaderMap::new();
        for text in texts {
            headers.append("WWW-Authenticate", text.parse().unwrap());
        }
        question(&headers)
    };
    let digest = |algorithm: &str, nonce: &str| {
        format!("Digest qop=\"auth\",algorithm={algorithm},realm=\"zoo\",nonce=\"{nonce}\",stale=false")
    };
    let good = Some(("zoo".to_owned(), "n1".to_owned(), 0));
    assert_eq!(asked(&[digest("MD5", "n1")]), good);
    assert_eq!(
        asked(&[
            digest("MD5-sess", "n2"),
            "Basic realm=\"zoo\"".into(),
            digest("MD5", "n1")
        ]),
        good
    );
    assert_eq!(asked(&[digest("MD5-sess", "n1"), digest("SHA-256", "n1")]), None);
    assert_eq!(asked(&[]), None);
    // These could end the value or the header in the answer.
    for nonce in ["a\"b", "a\\b", "a b", "a\tb"] {
        assert_eq!(asked(&[digest("MD5", nonce)]), None, "{nonce}");
    }
}

#[test]
fn the_login_goes_over_the_same_connection() {
    let good = || ok(json!({"id": 0, "result": 1}));
    let fake = Fake::new(vec![wants_login("n1"), good(), good(), wants_login("n2"), good()]);
    let mut server = fake.server(login());
    for _ in 0..3 {
        assert_eq!(server.call("method", json!([])).unwrap(), 1);
    }
    let asked = fake.asked.lock().unwrap();
    assert_eq!(asked.len(), 5);
    assert!(asked.iter().all(|(connection, ..)| *connection == 0));
    assert!(
        !asked[0].1.contains("authorization"),
        "nobody has asked for it yet"
    );
    for (n, nonce, count) in [(1, "n1", 1), (2, "n1", 2), (3, "n1", 3), (4, "n2", 1)] {
        let head = &asked[n].1;
        let part = |name: &str| {
            let (_, rest) = head.split_once(&format!("{name}=")).unwrap();
            rest.split([',', '\r'])
                .next()
                .unwrap()
                .trim_matches('"')
                .to_owned()
        };
        assert_eq!(
            (part("username"), part("realm"), part("uri")),
            ("mufasa".into(), "zoo".into(), "/rpc".into())
        );
        assert_eq!(
            (part(" nonce"), part("nc")),
            (nonce.into(), format!("{count:08x}"))
        );
        let own = part("cnonce");
        let proof = login().unwrap().proof("POST:/rpc", "zoo", nonce, count, &own);
        assert_eq!((own.len(), part("response")), (32, proof));
    }
}

#[test]
fn a_wrong_login_is_an_error() {
    // The password is wrong, or nobody has asked for one that this program knows.
    for answers in [
        vec![wants_login("n1"), wants_login("n2")],
        vec![
            with_status("401 Unauthorized", "", ""),
            with_status("401 Unauthorized", "", ""),
        ],
        vec![wants_login("n\\\"1"), with_status("401 Unauthorized", "", "")],
        vec![wants_login("n 1"), with_status("401 Unauthorized", "", "")],
    ] {
        let fake = Fake::new(answers);
        let error = NoAnswer::from(fake.server(login()).call("method", json!([])).unwrap_err());
        assert!(error.0.contains("HTTP status 401"), "{error}");
        assert_eq!(fake.asked.lock().unwrap().len(), 2);
    }
}
