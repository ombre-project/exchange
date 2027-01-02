// SPDX-License-Identifier: BSD-3-Clause
//! Requests to a server: JSON over HTTP, with the login that Ombre's programs ask for. To another computer, everything
//! goes through TLS, and through a proxy if the user wants that.

use md5::{Digest as _, Md5};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use swap_engine::NoAnswer;
use ureq::http::{HeaderMap, HeaderName, HeaderValue, Response, StatusCode, Uri};
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::{Agent, Proxy};
use zeroize::Zeroizing;

/// No answer of an honest server is longer than this.
const LARGEST_ANSWER: u64 = 32 << 20;

/// The name and the password for `ombred` or `ombre-wallet-rpc`.
#[derive(Clone)]
pub struct Login {
    /// The name.
    pub user: String,
    /// The password.
    pub password: Zeroizing<String>,
}

/// Why a request brought no result.
#[derive(Debug)]
pub(crate) enum Failure {
    /// There was no usable answer.
    NoAnswer(NoAnswer),
    /// The server itself reported this error.
    Refused {
        code: i64,
        message: String,
        server: String,
    },
}

impl From<NoAnswer> for Failure {
    fn from(error: NoAnswer) -> Self {
        Self::NoAnswer(error)
    }
}

impl From<Failure> for NoAnswer {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::NoAnswer(error) => error,
            Failure::Refused {
                code,
                message,
                server,
            } => Self(format!("{server}: {message} ({code})")),
        }
    }
}

/// One method with its parameters.
pub(crate) type Request<'a> = (&'a str, Value);

/// A server, and the connection to it.
pub(crate) struct Server {
    /// Where it is, with the path.
    url: String,
    /// The same without the path. For a server on another computer, the path can contain a key that belongs to the
    /// user, so only this is shown.
    name: String,
    /// Where it takes JSON-RPC requests: a path below the URL, or nothing.
    json_rpc: &'static str,
    agent: Agent,
    login: Option<Login>,
    /// A header with a key that belongs to the user.
    key: Option<(HeaderName, HeaderValue)>,
    /// What the server wants to have in the answer to its question for the login: `realm` and `nonce`. And how often
    /// this side has answered it.
    question: Option<(String, String, u32)>,
    /// How many requests it takes at once, as far as this side knows.
    at_once: usize,
}

impl Server {
    pub(crate) fn new(
        url: &str,
        json_rpc: &'static str,
        login: Option<Login>,
        timeout: Duration,
    ) -> Result<Self, NoAnswer> {
        Self::through(None, url, json_rpc, login, timeout)
    }

    /// The same for a server that this computer reaches through a SOCKS5 proxy, for example Tor. The proxy listens at
    /// this port of this computer.
    pub(crate) fn through(
        proxy: Option<u16>,
        url: &str,
        json_rpc: &'static str,
        login: Option<Login>,
        timeout: Duration,
    ) -> Result<Self, NoAnswer> {
        Self::with_roots(proxy, url, json_rpc, login, timeout, system_roots)
    }

    /// Without TLS, this talks only to this computer. So nobody in the network can read or change anything.
    fn with_roots(
        proxy: Option<u16>,
        url: &str,
        json_rpc: &'static str,
        login: Option<Login>,
        timeout: Duration,
        roots: impl FnOnce() -> Result<Vec<Certificate<'static>>, NoAnswer>,
    ) -> Result<Self, NoAnswer> {
        let mut name = name(url).ok_or(NoAnswer(format!(
            "{}: only https://HOST and http://127.0.0.1:PORT are possible",
            url.split('/').take(3).collect::<Vec<_>>().join("/")
        )))?;
        // A server ties the login to one connection, so the answer to its question must use the same one. A proxy from
        // the environment and a redirection to somewhere else have no place here.
        let mut config = Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .max_idle_connections_per_host(1)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(timeout));
        if url.starts_with("https:") {
            let tls = TlsConfig::builder()
                .root_certs(RootCerts::from(roots()?))
                .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()));
            config = config.https_only(true).tls_config(tls.build());
        }
        // What is on this computer needs no proxy. For everything else, the proxy gets the name and finds the server, so
        // nobody else gets to know the name. Tor may need a while for that.
        let is_here = name
            .split('/')
            .nth(2)
            .is_some_and(|host| host.split(':').next() == Some("127.0.0.1"));
        if let Some(port) = proxy.filter(|_| !is_here) {
            let proxy = Proxy::new(&format!("socks5h://127.0.0.1:{port}"));
            let proxy = proxy.map_err(|error| NoAnswer(error.to_string()))?;
            config = config.proxy(Some(proxy)).timeout_connect(None);
            name = format!("{name} through the proxy at port {port}");
        }
        Ok(Self {
            url: url.trim_end_matches('/').into(),
            name,
            json_rpc,
            agent: config.build().into(),
            login,
            key: None,
            question: None,
            at_once: usize::MAX,
        })
    }

    /// Sends a key along with every request, in this header.
    pub(crate) fn with_key(mut self, header: &str, key: &str) -> Result<Self, NoAnswer> {
        let wrong = || self.error("this is no header for a key");
        let header = header.parse().map_err(|_| wrong())?;
        let key: HeaderValue = key.parse().map_err(|_| wrong())?;
        self.key = Some((header, key));
        Ok(self)
    }

    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    /// What identifies the server, without the path.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn error(&self, what: impl core::fmt::Display) -> NoAnswer {
        NoAnswer(format!("{}: {what}", self.name))
    }

    /// Sends one JSON-RPC request.
    pub(crate) fn call(&mut self, method: &str, parameters: Value) -> Result<Value, Failure> {
        let request = json!({"jsonrpc": "2.0", "id": 0, "method": method, "params": parameters});
        let answer = self.post(self.json_rpc, &request)?;
        self.result(answer, 0)
    }

    /// Sends several JSON-RPC requests, as many at once as the server takes. Every one of them must bring a result.
    pub(crate) fn batch(&mut self, requests: &[Request<'_>]) -> Result<Vec<Value>, Failure> {
        let (mut results, mut left) = (Vec::new(), requests);
        while !left.is_empty() {
            let (now, later) = left.split_at(left.len().min(self.at_once));
            if let [(method, parameters)] = now {
                results.push(self.call(method, parameters.clone())?);
            } else if let Some(answers) = self.list(now)? {
                results.extend(answers);
            } else {
                self.at_once = now.len() / 2;
                continue;
            }
            left = later;
        }
        Ok(results)
    }

    /// Sends a list of requests. `None`: the server refuses the list as a whole. Some take only short ones or none.
    fn list(&mut self, requests: &[Request<'_>]) -> Result<Option<Vec<Value>>, Failure> {
        let numbered = requests.iter().enumerate();
        let body = numbered.map(|(id, (method, parameters))| {
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": parameters})
        });
        let answer = self.post(self.json_rpc, &Value::Array(body.collect()))?;
        let Value::Array(mut answers) = answer else {
            return match self.result(answer, u64::MAX) {
                Err(Failure::Refused { .. }) => Ok(None),
                _ => Err(self.error("no list of answers").into()),
            };
        };
        if answers.len() != requests.len() {
            // Some put the reason why they refuse the list into a list of its own.
            return match &answers[..] {
                [answer] if answer["error"]["message"].is_string() => Ok(None),
                _ => Err(self.error("not one answer for each request").into()),
            };
        }
        // They may come in any order.
        answers.sort_by_key(|answer| answer["id"].as_u64());
        let answers = answers.into_iter().zip(0..);
        let results: Result<_, _> = answers.map(|(answer, id)| self.result(answer, id)).collect();
        results.map(Some)
    }

    fn result(&self, mut answer: Value, id: u64) -> Result<Value, Failure> {
        if let Some(message) = answer["error"]["message"].as_str() {
            return Err(Failure::Refused {
                code: answer["error"]["code"].as_i64().unwrap_or(0),
                message: harmless(message),
                server: self.name.clone(),
            });
        }
        if answer["id"].as_u64() != Some(id) {
            return Err(self.error("this is no answer to the request").into());
        }
        let result = answer.as_object_mut().and_then(|answer| answer.remove("result"));
        Ok(result.ok_or(self.error("an answer without a result"))?)
    }

    /// Sends a request to a path of the server, and gives the JSON that comes back.
    pub(crate) fn post(&mut self, path: &str, body: &Value) -> Result<Value, NoAnswer> {
        let body = body.to_string();
        let mut answer = self.post_once(path, &body)?;
        if answer.status() == StatusCode::UNAUTHORIZED && self.login.is_some() {
            // The first request on every connection fails like this.
            self.question = question(answer.headers());
            self.read(&mut answer)?;
            answer = self.post_once(path, &body)?;
        }
        let text = self.read(&mut answer)?;
        let json = serde_json::from_slice::<Value>(&text);
        match (answer.status(), json) {
            (StatusCode::OK, json) => json.map_err(|error| self.error(format!("no JSON: {error}"))),
            // Some servers also say with the status that they refuse a request. The reason is in the JSON.
            (status, Ok(json))
                if status != StatusCode::TOO_MANY_REQUESTS && json["error"]["message"].is_string() =>
            {
                Ok(json)
            }
            // The request is too large for the server, or it takes no lists.
            (status @ (StatusCode::BAD_REQUEST | StatusCode::PAYLOAD_TOO_LARGE), _) => {
                Ok(json!({"error": {"message": format!("HTTP status {status}")}}))
            }
            (status, _) => Err(self.error(format!("HTTP status {status}"))),
        }
    }

    /// Asks for a path of the server, and gives the JSON that comes back.
    pub(crate) fn get(&mut self, path: &str) -> Result<Value, NoAnswer> {
        let mut request = self.agent.get(format!("{}{path}", self.url));
        if let Some((header, key)) = &self.key {
            request = request.header(header, key);
        }
        let mut answer = request.call().map_err(|error| self.error(error))?;
        let text = self.read(&mut answer)?;
        let json = serde_json::from_slice::<Value>(&text);
        match (answer.status(), json) {
            (StatusCode::OK, json) => json.map_err(|error| self.error(format!("no JSON: {error}"))),
            (status, json) => {
                let why = json.unwrap_or_default()["message"].as_str().map(harmless);
                let why = why.map(|why| format!(": {why}")).unwrap_or_default();
                Err(self.error(format!("HTTP status {status}{why}")))
            }
        }
    }

    fn post_once(&mut self, path: &str, body: &str) -> Result<Response<ureq::Body>, NoAnswer> {
        let url = format!("{}{path}", self.url);
        let mut request = self.agent.post(&url).header("Content-Type", "application/json");
        if let (Some(login), Some((realm, nonce, count))) = (&self.login, &mut self.question) {
            *count += 1;
            request = request.header("Authorization", login.answer(realm, nonce, *count, path)?);
        }
        request.send(body).map_err(|error| self.error(error))
    }

    fn read(&self, answer: &mut Response<ureq::Body>) -> Result<Vec<u8>, NoAnswer> {
        let body = answer.body_mut().with_config().limit(LARGEST_ANSWER);
        body.read_to_vec().map_err(|error| self.error(error))
    }
}

/// A text from somebody else, without anything that could do something to a terminal.
fn harmless(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// The part of a URL that identifies the server, if this program may talk to it.
fn name(url: &str) -> Option<String> {
    let parsed: Uri = url.parse().ok()?;
    let (host, port) = (parsed.host()?, parsed.port().map(|port| port.as_u16()));
    let name = match (parsed.scheme_str()?, port) {
        ("https", None) => format!("https://{host}"),
        ("https", Some(port)) => format!("https://{host}:{port}"),
        ("http", Some(port)) if host == "127.0.0.1" => format!("http://{host}:{port}"),
        _ => return None,
    };
    // Every server has only one spelling. And with a login in the URL, nobody can see at once where it leads.
    let usual = !host.is_empty() && !host.ends_with('.') && host.to_lowercase() == host && port != Some(0);
    let plain = !url.contains(['@', '#', '\\']) && url.bytes().all(|c| c.is_ascii_graphic());
    let rest = url.strip_prefix(&name)?;
    (usual && plain && (rest.is_empty() || rest.starts_with(['/', '?']))).then_some(name)
}

/// The root certificates of this computer.
fn system_roots() -> Result<Vec<Certificate<'static>>, NoAnswer> {
    let found = rustls_native_certs::load_native_certs();
    if found.certs.is_empty() {
        let why = found.errors.first().map(ToString::to_string).unwrap_or_default();
        return Err(NoAnswer(format!(
            "this computer has no root certificates, so nothing can go through TLS. Install the package \
             ca-certificates. {why}"
        )));
    }
    let roots = found
        .certs
        .iter()
        .map(|root| Certificate::from_der(root).to_owned());
    Ok(roots.collect())
}

impl Login {
    /// A login that nobody can guess.
    pub(crate) fn random() -> Result<Self, NoAnswer> {
        Ok(Self {
            user: "ombre-exchange".into(),
            password: random_text()?,
        })
    }

    /// The header with the proof that this side knows the password: RFC 2617 with MD5 and `qop=auth`. Ombre's programs
    /// know nothing better.
    fn answer(&self, realm: &str, nonce: &str, count: u32, path: &str) -> Result<String, NoAnswer> {
        let (user, own_nonce) = (&self.user, random_text()?);
        let proof = self.proof(&format!("POST:{path}"), realm, nonce, count, &own_nonce);
        Ok(format!(
            "Digest username=\"{user}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{path}\", algorithm=MD5, \
             qop=auth, nc={count:08x}, cnonce=\"{}\", response=\"{proof}\"",
            *own_nonce
        ))
    }

    /// The value `response` in that header.
    fn proof(&self, request: &str, realm: &str, nonce: &str, count: u32, own_nonce: &str) -> String {
        let secret = md5(&Zeroizing::new(format!(
            "{}:{realm}:{}",
            self.user, *self.password
        )));
        md5(&format!(
            "{secret}:{nonce}:{count:08x}:{own_nonce}:auth:{}",
            md5(request)
        ))
    }
}

/// 32 random hexadecimal digits.
fn random_text() -> Result<Zeroizing<String>, NoAnswer> {
    let mut bytes = Zeroizing::new([0; 16]);
    getrandom::fill(&mut *bytes).map_err(|error| NoAnswer(format!("no random numbers: {error}")))?;
    Ok(Zeroizing::new(hex(&*bytes)))
}

fn md5(text: &str) -> String {
    hex(&Md5::digest(text))
}

/// Bytes as Ombre's programs write them.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `realm` and `nonce` of the header in which the server asks for a login with MD5.
fn question(headers: &HeaderMap) -> Option<(String, String, u32)> {
    let mut texts = headers
        .get_all("WWW-Authenticate")
        .iter()
        .filter_map(|text| text.to_str().ok());
    texts.find_map(|text| {
        let part = |name: &str| {
            let (_, rest) = text.split_once(&format!("{name}="))?;
            let value = rest.split(',').next().unwrap_or_default().trim_matches('"');
            // Nothing in here can end the header or a value in it.
            let plain = value
                .bytes()
                .all(|c| c.is_ascii_graphic() && c != b'"' && c != b'\\');
            plain.then(|| value.to_owned())
        };
        (part("algorithm")? == "MD5").then_some(())?;
        Some((part("realm")?, part("nonce")?, 0))
    })
}

#[cfg(test)]
pub(crate) mod tests;
