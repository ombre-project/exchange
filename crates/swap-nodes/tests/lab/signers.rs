// SPDX-License-Identifier: BSD-3-Clause
//! The signers of Ombre's checkpoints on a private network, a stand-in for their contract on Algorand, and a stand-in
//! for Tor.

use super::evm::from_hex;
use super::ombre::Ombred;
use super::*;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::prelude::{BASE64_STANDARD, Engine as _};
use swap_keys::Word;

/// The height and the hash of a block.
pub type Decision = (u64, Word);

/// Signer number i. Everybody knows these keys: the seed is one byte, 32 times, as in Ombre's own tests.
pub fn key(i: u8) -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[i + 1; 32]).unwrap()
}

pub fn public(i: u8) -> Word {
    key(i).public_key().as_ref().try_into().unwrap()
}

pub fn digits(bytes: &[u8]) -> String {
    evm::hex(bytes)[2..].to_owned()
}

/// Five signers, and what they have decided.
pub struct Council {
    pub number: u8,
    pub app_id: u64,
    /// The bond in OMB, with the address and the proof of the last signer. The others need none.
    pub bond: Option<(u64, String, String)>,
    pub last: Decision,
    /// The one before that.
    pub before: Decision,
}

impl Council {
    /// They begin with the first block of a private network.
    pub fn new(number: u8, app_id: u64) -> Self {
        let genesis = swap_keys::Network::Regtest.genesis();
        Self {
            number,
            app_id,
            bond: None,
            last: (0, genesis),
            before: (0, [0; 32]),
        }
    }

    /// The list as Ombre writes it.
    pub fn list(&self) -> String {
        let keys = [0, 1, 2, 3, 4].map(|i| digits(&public(i)));
        let head = format!("{}:0:{}:3", self.number, self.app_id);
        match &self.bond {
            None => format!("{head}:{}", keys.join(",")),
            Some((bond, address, proof)) => {
                let [exempt @ .., last] = keys;
                format!(
                    "{head}:{bond}:{}/exempt,{last}/{address}/{proof}",
                    exempt.join("/exempt,")
                )
            }
        }
    }

    /// What they sign for a decision.
    pub fn body(&self, block: Decision, before: Decision) -> Vec<u8> {
        let mut body = b"OMBRNOT1".to_vec();
        body.extend([self.number, 3]);
        for (height, hash) in [block, before] {
            body.extend(height.to_le_bytes());
            body.extend(hash);
        }
        body
    }

    /// The last decision with the signatures of these signers.
    pub fn record(&self, by: &[u8]) -> Vec<u8> {
        let mut record = self.body(self.last, self.before);
        let parts = by
            .iter()
            .map(|i| [&[*i][..], key(*i).sign(&record).as_ref()].concat());
        let parts = parts.collect::<Vec<_>>().concat();
        record.push(by.len() as u8);
        record.extend(parts);
        record
    }

    /// They decide on a block of this node, which must have been started with their list and `--checkpoint-signer`.
    pub fn decide(&mut self, node: &Ombred, height: u64) {
        self.vote(node, height);
        assert_eq!(self.submit(node, &[0, 1, 2]), "final");
    }

    /// They decide on every fifth block, as soon as five more are on top of it.
    pub fn work(&mut self, node: &Ombred, algorand: &Algorand) {
        let height = (node.height() - 6) / 5 * 5;
        if self.last.0 < height {
            self.decide(node, height);
            algorand.shows(&Contract::of(self));
        }
    }

    /// The contract has their decision, but no node knows it yet.
    pub fn vote(&mut self, node: &Ombred, height: u64) {
        self.before = std::mem::replace(&mut self.last, (height, hash_at(node, height)));
    }

    /// Tells the node what the contract has decided, with these signatures.
    pub fn submit(&self, node: &Ombred, by: &[u8]) -> String {
        let record = json!({"record": digits(&self.record(by))});
        let answer = node.rpc.call("submit_checkpoint", record);
        answer["state"].as_str().unwrap().to_owned()
    }
}

pub fn hash_at(node: &Ombred, height: u64) -> Word {
    let header = node
        .rpc
        .call("get_block_header_by_height", json!({"height": height}));
    let hash = format!("0x{}", header["block_header"]["hash"].as_str().unwrap());
    from_hex(&hash.into()).try_into().unwrap()
}

/// What a node of Algorand says about an application.
#[derive(Clone)]
pub struct Contract {
    pub id: u64,
    /// The state of each signer, without the vote.
    pub signers: Vec<Vec<u8>>,
    pub last: Decision,
    pub before: Decision,
}

impl Contract {
    /// As the second version of the contract shows it: with a byte that says who needs no bond.
    pub fn of(council: &Council) -> Self {
        let signer = |i| {
            let exempt = i < 4 || council.bond.is_none();
            [&public(i)[..], &[exempt.into()]].concat()
        };
        Self {
            id: council.app_id,
            signers: (0..5).map(signer).collect(),
            last: council.last,
            before: council.before,
        }
    }

    pub fn answer(&self) -> Value {
        let entry = |name: &str, bytes: &[u8]| {
            let (key, bytes) = (BASE64_STANDARD.encode(name), BASE64_STANDARD.encode(bytes));
            json!({"key": key, "value": {"bytes": bytes, "type": 1, "uint": 0}})
        };
        let signers = self.signers.iter().enumerate();
        let vote = [0; 40];
        let mut state: Vec<Value> = signers
            .map(|(place, signer)| entry(&place.to_string(), &[signer, &vote[..]].concat()))
            .collect();
        let decisions =
            [self.last, self.before].map(|(height, hash)| [&height.to_be_bytes()[..], &hash].concat());
        state.push(entry("latest", &decisions.concat()));
        json!({"id": self.id, "params": {
            "approval-program": "CoEBQw==", "clear-state-program": "CoEBQw==",
            "creator": "MKJ3WLJG7DBFPDVGYKG2QY3QCESAB6NGCC3PYPKKZ2OFEAQYLHQI7FI23E",
            "global-state": state,
            "global-state-schema": {"num-byte-slice": 6, "num-uint": 0},
            "local-state-schema": {"num-byte-slice": 0, "num-uint": 0},
        }})
    }
}

/// A node of Algorand that says what a test wants.
pub struct Algorand {
    pub url: String,
    answer: Arc<Mutex<String>>,
    /// The headers of every request.
    pub asked: Arc<Mutex<Vec<String>>>,
}

impl Algorand {
    /// The port says where it listens, and with TLS it proves to be `example.com`.
    pub fn new(with_tls: bool) -> Self {
        let port = free_port();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
        let (answer, asked) = (Arc::new(Mutex::new(String::new())), Arc::default());
        let node = Self {
            url: if with_tls {
                format!("https://example.com:{port}")
            } else {
                format!("http://127.0.0.1:{port}")
            },
            answer,
            asked,
        };
        let wrap = with_tls.then(|| tls(include_bytes!("../../src/rpc/certificates/other-name.pem")));
        let (answer, asked) = (node.answer.clone(), node.asked.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (wrap, answer, asked) = (wrap.clone(), answer.clone(), asked.clone());
                std::thread::spawn(move || {
                    let stream = stream.unwrap();
                    let stream = match wrap {
                        Some(wrap) => wrap(stream),
                        None => Box::new(stream),
                    };
                    tell(stream, &answer, &asked)
                });
            }
        });
        node
    }

    /// From now on, it shows this state of the contract.
    pub fn shows(&self, contract: &Contract) {
        self.says("200 OK", &contract.answer().to_string());
    }

    pub fn says(&self, status: &str, body: &str) {
        let length = body.len();
        *self.answer.lock().unwrap() = format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\n\r\n{body}");
    }
}

/// Gives this answer to every request, and keeps the headers of the requests.
fn tell(stream: Box<dyn Stream>, answer: &Mutex<String>, asked: &Mutex<Vec<String>>) -> std::io::Result<()> {
    let (mut reader, mut head) = (BufReader::new(stream), String::new());
    while reader.read_line(&mut head)? > 0 {
        if head.ends_with("\r\n\r\n") {
            asked.lock().unwrap().push(std::mem::take(&mut head));
            let answer = answer.lock().unwrap().clone();
            reader.get_mut().write_all(answer.as_bytes())?;
            reader.get_mut().flush()?;
        }
    }
    Ok(())
}

/// A SOCKS5 proxy, like the one of Tor.
pub struct Proxy {
    pub port: u16,
    /// The names and ports that it was asked for.
    pub asked: Arc<Mutex<Vec<(String, u16)>>>,
}

impl Proxy {
    /// Every name leads to this computer.
    pub fn new() -> Self {
        let port = free_port();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
        let asked: Arc<Mutex<Vec<_>>> = Arc::default();
        let list = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let list = list.clone();
                std::thread::spawn(move || carry(stream.unwrap(), &list));
            }
        });
        Self { port, asked }
    }
}

/// Does what the client wants, and carries the bytes until one side has enough.
fn carry(mut stream: TcpStream, list: &Mutex<Vec<(String, u16)>>) -> std::io::Result<()> {
    let mut ways = [0; 2];
    stream.read_exact(&mut ways)?;
    let mut ways = vec![0; ways[1].into()];
    stream.read_exact(&mut ways)?;
    assert!(ways.contains(&0), "without a login");
    stream.write_all(&[5, 0])?;
    let mut head = [0; 5];
    stream.read_exact(&mut head)?;
    assert_eq!(head[..4], [5, 1, 0, 3], "a name, and not an address");
    let mut rest = vec![0; usize::from(head[4]) + 2];
    stream.read_exact(&mut rest)?;
    let (name, port) = rest.split_at(head[4].into());
    let port = u16::from_be_bytes([port[0], port[1]]);
    list.lock()
        .unwrap()
        .push((String::from_utf8(name.into()).unwrap(), port));
    let mut other = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])?;
    let (mut from, mut to) = (stream.try_clone()?, other.try_clone()?);
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut from, &mut to);
        to.shutdown(std::net::Shutdown::Both)
    });
    std::io::copy(&mut other, &mut stream)?;
    stream.shutdown(std::net::Shutdown::Both)
}
