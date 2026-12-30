// SPDX-License-Identifier: BSD-3-Clause
//! Servers that answer in every wrong way. Nothing of that may do more than bring an error.

use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

const TIMEOUT: Duration = Duration::from_secs(5);

/// A server that gives these answers, one after the other, on as many connections as it takes. An empty answer closes
/// the connection.
struct Fake {
    url: String,
    /// What it was asked: the number of the connection, the headers in small letters, and the body.
    asked: Arc<Mutex<Vec<(usize, String, String)>>>,
}

impl Fake {
    fn new(answers: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let requests = asked.clone();
        std::thread::spawn(move || {
            let mut answers = answers.into_iter();
            for (number, stream) in listener.incoming().enumerate() {
                let stream = stream.unwrap();
                let mut reader = BufReader::new(&stream);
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
                    if answer.is_empty() || (&stream).write_all(answer.as_bytes()).is_err() {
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

fn with_status(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{headers}\r\n{body}",
        body.len()
    )
}

fn ok(body: impl ToString) -> String {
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
    assert_eq!(wrong, "URL: HTTP status 400 Bad Request");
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
        (refused, "no (7)"),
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
