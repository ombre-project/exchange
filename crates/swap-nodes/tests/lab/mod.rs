// SPDX-License-Identifier: BSD-3-Clause
//! Real programs for the tests, all of them on 127.0.0.1 and without any other network: Anvil from Foundry as
//! Arbitrum One and as Ethereum, a source that passes on what Anvil says and can lie, and Ombre's node on a private
//! network. The clock is under control, so that two days take only seconds.
//!
//! `ANVIL` names the program `anvil`, and `OMBRE_BIN` the folder with `ombred` and `ombre-wallet-rpc`. The contracts
//! must be compiled already: `cd contracts && forge build`.
#![allow(dead_code)] // every test file uses another part of this

pub mod evm;
pub mod ombre;
pub mod signers;
pub mod world;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

/// A program that ends together with this process, even if that is killed.
pub struct Program(Child);

impl Program {
    pub fn start(program: &Path, arguments: &[&str], output: &Path) -> Self {
        const UNTIL_THE_PARENT_ENDS: &str = r#""$@" & child=$!; read _; kill "$child"; wait "$child""#;
        let file = std::fs::File::create(output).unwrap();
        let child = Command::new("sh")
            .args(["-c", UNTIL_THE_PARENT_ENDS, "sh"])
            .arg(program)
            .args(arguments)
            .env("HOME", output.parent().unwrap())
            .stdin(Stdio::piped())
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .spawn()
            .unwrap();
        Self(child)
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        self.0.wait().unwrap();
    }
}

/// A free port. Every test process takes them from its own part of the range, so that two never get the same one.
pub fn free_port() -> u16 {
    static NEXT: Mutex<u16> = Mutex::new(0);
    let mut next = NEXT.lock().unwrap();
    for _ in 0..4000 {
        let port = 21000 + (std::process::id() as u16 % 40 * 100 + *next) % 4000;
        *next += 1;
        if TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
            return port;
        }
    }
    panic!("no free port from 21000 to 24999");
}

/// A new folder for one test. It is on the disk and not in the memory, because the chain of a node needs some space. It
/// stays until the next run, so that somebody can look into it after a failure.
pub fn folder(name: &str) -> PathBuf {
    static OLD_ONES: Once = Once::new();
    let all = Path::new(env!("CARGO_TARGET_TMPDIR"));
    OLD_ONES.call_once(|| {
        for old in std::fs::read_dir(all).unwrap().map(Result::unwrap) {
            let name = old.file_name().into_string().unwrap();
            let process = name.rsplit('-').next().unwrap();
            // After a restart of the computer, an old one can even have the number of this process.
            let is_over = !Path::new("/proc").join(process).exists();
            if is_over || process == std::process::id().to_string() {
                let _ = std::fs::remove_dir_all(old.path()); // another process may do the same now
            }
        }
    });
    let folder = all.join(format!("{name}-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    folder
}

/// Asks a server directly, and not with the code that is to be tested.
#[derive(Clone)]
pub struct Rpc {
    agent: ureq::Agent,
    pub url: String,
    path: &'static str,
}

impl Rpc {
    pub fn new(port: u16, path: &'static str) -> Self {
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false);
        Self {
            agent: config
                .timeout_global(Some(Duration::from_secs(300)))
                .build()
                .into(),
            url: format!("http://127.0.0.1:{port}"),
            path,
        }
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        let request = self
            .agent
            .post(format!("{}{path}", self.url))
            .content_type("application/json");
        let mut answer = request
            .send(body.to_string())
            .map_err(|error| error.to_string())?;
        let text = answer.body_mut().with_config().limit(1 << 28).read_to_string();
        serde_json::from_str(&text.map_err(|error| error.to_string())?).map_err(|error| error.to_string())
    }

    pub fn try_call(&self, method: &str, parameters: Value) -> Result<Value, String> {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": parameters});
        let mut answer = self.post(self.path, &request)?;
        match answer["error"].take() {
            Value::Null => Ok(answer["result"].take()),
            error => Err(error.to_string()),
        }
    }

    pub fn call(&self, method: &str, parameters: Value) -> Value {
        let result = self.try_call(method, parameters);
        result.unwrap_or_else(|error| panic!("{} {method}: {error}", self.url))
    }

    /// Waits until the server answers.
    pub fn wait(&self, method: &str) {
        let end = Instant::now() + Duration::from_secs(60);
        while let Err(error) = self.try_call(method, json!([])) {
            assert!(Instant::now() < end, "{} does not start: {error}", self.url);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Changes an answer on its way: it gets the method, the parameters and the answer. False: there is no answer at all.
pub type Rule = Box<dyn Fn(&str, &Value, &mut Value) -> bool + Send>;

/// Says whether a request may pass, by its method and its parameters.
pub type Gate = Box<dyn Fn(&str, &Value) -> bool + Send>;

/// A second source for the same chain. It passes everything on, and changes the answers if a test wants that.
pub struct Relay {
    pub url: String,
    gate: Arc<Mutex<Gate>>,
    rule: Arc<Mutex<Rule>>,
    /// The methods that were asked for.
    pub asked: Arc<Mutex<Vec<String>>>,
}

/// A connection, with or without TLS.
trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

/// Puts TLS around connections, with this certificate. Whoever trusts `src/rpc/certificates/root.pem` accepts it.
fn tls(certificate: &[u8]) -> impl Fn(TcpStream) -> Box<dyn Stream> + Clone + Send + 'static {
    // The key for the tests is no secret: 32 times the same byte, after the head that says what kind of key it is.
    let head = b"\x30\x2e\x02\x01\x00\x30\x05\x06\x03\x2b\x65\x70\x04\x22\x04\x20";
    let key = PrivatePkcs8KeyDer::from([&head[..], &[2; 32]].concat());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_slice(certificate).unwrap()],
            key.into(),
        );
    let config = Arc::new(config.unwrap());
    move |stream| {
        let connection = ServerConnection::new(config.clone()).unwrap();
        Box::new(StreamOwned::new(connection, stream))
    }
}

impl Relay {
    pub fn new(to: Rpc) -> Self {
        Self::with(to, "http://127.0.0.1", |stream| Box::new(stream))
    }

    /// The same behind TLS.
    pub fn with_tls(to: Rpc) -> Self {
        let wrap = tls(include_bytes!("../../src/rpc/certificates/good.pem"));
        Self::with(to, "https://127.0.0.1", wrap)
    }

    /// The same on another computer, as it seems. Only [`signers::Proxy`] finds it.
    pub fn far_away(to: Rpc) -> Self {
        let wrap = tls(include_bytes!("../../src/rpc/certificates/other-name.pem"));
        Self::with(to, "https://example.com", wrap)
    }

    fn with(
        to: Rpc,
        host: &str,
        wrap: impl Fn(TcpStream) -> Box<dyn Stream> + Clone + Send + 'static,
    ) -> Self {
        let port = free_port();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
        let gate: Arc<Mutex<Gate>> = Arc::new(Mutex::new(Box::new(|_, _| true)));
        let rule: Arc<Mutex<Rule>> = Arc::new(Mutex::new(Box::new(|_, _, _| true)));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let relay = Self {
            url: format!("{host}:{port}"),
            gate,
            rule,
            asked,
        };
        let (gate, rule, asked) = (relay.gate.clone(), relay.rule.clone(), relay.asked.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (to, gate, rule, asked) = (to.clone(), gate.clone(), rule.clone(), asked.clone());
                let wrap = wrap.clone();
                std::thread::spawn(move || serve(wrap(stream.unwrap()), &to, &gate, &rule, &asked));
            }
        });
        relay
    }

    /// Lets only some of the requests pass. The connection ends at every other one.
    pub fn allow(&self, gate: impl Fn(&str, &Value) -> bool + Send + 'static) {
        *self.gate.lock().unwrap() = Box::new(gate);
    }

    pub fn change(&self, rule: impl Fn(&str, &Value, &mut Value) -> bool + Send + 'static) {
        *self.rule.lock().unwrap() = Box::new(rule);
    }

    pub fn honest(&self) {
        self.change(|_, _, _| true);
    }
}

/// Reads one HTTP request: its path and its body.
fn read_request(reader: &mut impl BufRead) -> Option<(String, Vec<u8>)> {
    let (mut head, mut length) = (String::new(), 0);
    loop {
        let begin = head.len();
        if reader.read_line(&mut head).unwrap_or(0) == 0 {
            return None;
        }
        let line = head[begin..].trim().to_lowercase();
        if let Some(value) = line.strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
        if line.is_empty() {
            break;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some((head.split(' ').nth(1).unwrap_or_default().into(), body))
}

pub fn http_ok(body: &str) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len())
}

fn serve(
    stream: Box<dyn Stream>,
    to: &Rpc,
    gate: &Mutex<Gate>,
    rule: &Mutex<Rule>,
    asked: &Mutex<Vec<String>>,
) {
    let mut reader = BufReader::new(stream);
    while let Some((_, body)) = read_request(&mut reader) {
        let request: Value = serde_json::from_slice(&body).unwrap();
        let requests = request.as_array().cloned().unwrap_or(vec![request.clone()]);
        let methods: Vec<&str> = requests
            .iter()
            .map(|one| one["method"].as_str().unwrap())
            .collect();
        asked
            .lock()
            .unwrap()
            .extend(methods.iter().map(ToString::to_string));
        let mut all = requests.iter().zip(&methods);
        if !all.all(|(one, method)| gate.lock().unwrap()(method, &one["params"])) {
            return;
        }
        let Ok(mut answer) = to.post("", &request) else {
            return;
        };
        let answers = match &mut answer {
            Value::Array(answers) => answers.as_mut_slice(),
            answer => std::slice::from_mut(answer),
        };
        let mut all = requests.iter().zip(&methods).zip(answers);
        if !all.all(|((one, method), answer)| rule.lock().unwrap()(method, &one["params"], answer)) {
            return;
        }
        let (stream, answer) = (reader.get_mut(), http_ok(&answer.to_string()));
        let sent = stream.write_all(answer.as_bytes()).and_then(|()| stream.flush());
        if sent.is_err() {
            return;
        }
    }
}

/// Passes everything on to `ombred`, whatever it is. `rule` gets the path before each request, and then once more with
/// the answer, which it can change. It closes the connection by saying no.
pub fn pass_on(to: u16, rule: impl Fn(&str, Option<&mut Vec<u8>>) -> bool + Send + Sync + 'static) -> u16 {
    let port = free_port();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    let rule = Arc::new(rule);
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false);
    let agent: ureq::Agent = config.max_idle_connections_per_host(20).build().into();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (agent, rule) = (agent.clone(), rule.clone());
            std::thread::spawn(move || {
                let stream = stream.unwrap();
                let mut reader = BufReader::new(&stream);
                while let Some((path, body)) = read_request(&mut reader) {
                    if !rule(&path, None) {
                        return;
                    }
                    let answer = agent.post(format!("http://127.0.0.1:{to}{path}")).send(&body[..]);
                    let Ok(mut answer) = answer else {
                        return;
                    };
                    let mut body = answer
                        .body_mut()
                        .with_config()
                        .limit(1 << 28)
                        .read_to_vec()
                        .unwrap();
                    if !rule(&path, Some(&mut body)) {
                        return;
                    }
                    let head = format!(
                        "HTTP/1.1 {}\r\nContent-Length: {}\r\n\r\n",
                        answer.status(),
                        body.len()
                    );
                    if (&stream).write_all(&[head.as_bytes(), &body].concat()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}
