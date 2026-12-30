// SPDX-License-Identifier: BSD-3-Clause
//! Requests to a server on this computer: JSON over HTTP, with the login that Ombre's programs ask for.

use md5::{Digest as _, Md5};
use serde_json::{Value, json};
use std::time::Duration;
use swap_engine::NoAnswer;
use ureq::Agent;
use ureq::http::{HeaderMap, Response, StatusCode};
use zeroize::Zeroizing;

/// No answer of an honest server is longer than this.
const LARGEST_ANSWER: u64 = 32 << 20;

/// The name and the password for `ombred` or `ombre-wallet-rpc`.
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
    /// `http://127.0.0.1:PORT`, and maybe a path.
    url: String,
    /// Where it takes JSON-RPC requests: a path below the URL, or nothing.
    json_rpc: &'static str,
    agent: Agent,
    login: Option<Login>,
    /// What the server wants to have in the answer to its question for the login: `realm` and `nonce`. And how often
    /// this side has answered it.
    question: Option<(String, String, u32)>,
}

impl Server {
    /// This version talks only to this computer, because it has no TLS. So the network cannot read or change anything.
    pub(crate) fn new(
        url: &str,
        json_rpc: &'static str,
        login: Option<Login>,
        timeout: Duration,
    ) -> Result<Self, NoAnswer> {
        let rest = url.strip_prefix("http://127.0.0.1:").unwrap_or_default();
        let port = rest.split('/').next().unwrap_or_default();
        if !port
            .parse::<u16>()
            .is_ok_and(|number| number > 0 && number.to_string() == port)
        {
            return Err(NoAnswer(format!(
                "{url}: only http://127.0.0.1:PORT works in this version"
            )));
        }
        // A server ties the login to one connection, so the answer to its question must use the same one. A proxy from
        // the environment and a redirection to somewhere else have no place here.
        let config = Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .max_idle_connections_per_host(1)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(timeout))
            .build();
        Ok(Self {
            url: url.trim_end_matches('/').into(),
            json_rpc,
            agent: config.into(),
            login,
            question: None,
        })
    }

    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    fn error(&self, what: impl core::fmt::Display) -> NoAnswer {
        NoAnswer(format!("{}: {what}", self.url))
    }

    /// Sends one JSON-RPC request.
    pub(crate) fn call(&mut self, method: &str, parameters: Value) -> Result<Value, Failure> {
        let request = json!({"jsonrpc": "2.0", "id": 0, "method": method, "params": parameters});
        let answer = self.post(self.json_rpc, &request)?;
        self.result(answer, 0)
    }

    /// Sends several JSON-RPC requests at once. Every one of them must bring a result.
    pub(crate) fn batch(&mut self, requests: &[Request<'_>]) -> Result<Vec<Value>, Failure> {
        if requests.is_empty() {
            return Ok(Vec::new()); // JSON-RPC allows no empty list
        }
        let numbered = requests.iter().enumerate();
        let body = numbered.map(|(id, (method, parameters))| {
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": parameters})
        });
        let answer = self.post(self.json_rpc, &Value::Array(body.collect()))?;
        let Value::Array(mut answers) = answer else {
            // Some servers answer to a whole batch with one error.
            return Err(match self.result(answer, u64::MAX) {
                Err(failure @ Failure::Refused { .. }) => failure,
                _ => self.error("no list of answers").into(),
            });
        };
        // They may come in any order.
        answers.sort_by_key(|answer| answer["id"].as_u64());
        if answers.len() != requests.len() {
            return Err(self.error("not one answer for each request").into());
        }
        let answers = answers.into_iter().zip(0..);
        answers.map(|(answer, id)| self.result(answer, id)).collect()
    }

    fn result(&self, mut answer: Value, id: u64) -> Result<Value, Failure> {
        if let Some(message) = answer["error"]["message"].as_str() {
            return Err(Failure::Refused {
                code: answer["error"]["code"].as_i64().unwrap_or(0),
                message: message.chars().filter(|c| !c.is_control()).take(300).collect(),
                server: self.url.clone(),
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
            (status, _) => Err(self.error(format!("HTTP status {status}"))),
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
mod tests;
