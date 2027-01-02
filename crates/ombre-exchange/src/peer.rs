// SPDX-License-Identifier: BSD-3-Clause
//! Connections between two programs. They carry the offers and the four messages of a talk, and nothing else.
//!
//! This program only listens on this computer and only connects to it. For everything beyond that, there is Tor: it
//! makes the port reachable under an address that nobody else can have, finds the other side by such an address, and
//! encrypts everything in between. So neither side learns where the other one is.
//!
//! A message is its length in 4 bytes and then its bytes. Each connection has a thread of its own, which only moves
//! bytes: it hands every message over and waits until it is told what to answer. So nobody can hold up the rest of the
//! program by being slow.

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use swap_engine::message::LARGEST_MESSAGE;

/// Where the offers of others are, if their address names no port.
pub const PORT: u16 = 28_750;
/// How long somebody who connects may take for the first message, and both sides for each of the others. They may have
/// to ask their nodes.
const FIRST: Duration = Duration::from_secs(30);
const NEXT: Duration = Duration::from_secs(180);
/// How long Tor may take to find the other side.
const TOR: Duration = Duration::from_secs(120);
/// No more connections than this can come in at the same time.
const MOST: usize = 8;

/// The number of a connection.
pub type Line = u64;

/// What a connection reports.
pub enum News {
    /// Somebody has connected. This is the way to answer.
    New(Answers),
    /// The other side has sent this. The connection waits for the answer.
    Message(Vec<u8>),
    /// The connection is over, for this reason.
    Gone(String),
}

/// The way to answer a message: with a list of others, which can be empty. Dropping it ends the connection.
pub type Answers = Sender<Vec<Vec<u8>>>;

fn new_line() -> Line {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

/// Listens for others. Each of them first gets the message that `greeting` holds at that time. `tell` takes the news
/// and says whether the program still wants them.
pub fn listen<T>(port: u16, greeting: Arc<Mutex<Vec<u8>>>, tell: T) -> Result<(), String>
where
    T: Fn(Line, News) -> bool + Clone + Send + 'static,
{
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port));
    let listener = listener.map_err(|error| format!("port {port} on this computer: {error}"))?;
    let open = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else {
                std::thread::sleep(Duration::from_millis(100)); // there may be too many open files
                continue;
            };
            if open.fetch_add(1, Ordering::SeqCst) >= MOST {
                open.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let (line, (answers, wait)) = (new_line(), channel());
            if !tell(line, News::New(answers)) {
                return;
            }
            let (greeting, open, tell) = (greeting.clone(), open.clone(), tell.clone());
            std::thread::spawn(move || {
                let greeting = greeting.lock().map(|text| text.clone()).unwrap_or_default();
                let result =
                    send(&mut stream, &greeting).and_then(|()| carry(stream, line, FIRST, &tell, &wait));
                open.fetch_sub(1, Ordering::SeqCst);
                tell(line, News::Gone(result.err().unwrap_or_default()));
            });
        }
    });
    Ok(())
}

/// Connects to somebody else. The first message from there are the offers.
pub fn call<T>(address: &Address, tor: u16, tell: T) -> (Line, Answers)
where
    T: Fn(Line, News) -> bool + Send + 'static,
{
    let (line, (answers, wait)) = (new_line(), channel());
    let address = address.clone();
    std::thread::spawn(move || {
        let result = connect(&address, tor).and_then(|stream| carry(stream, line, NEXT, &tell, &wait));
        tell(line, News::Gone(result.err().unwrap_or_default()));
    });
    (line, answers)
}

/// Hands over what comes in, and sends what comes back, until one of the two sides has enough.
fn carry(
    mut stream: TcpStream,
    line: Line,
    first: Duration,
    tell: &impl Fn(Line, News) -> bool,
    wait: &Receiver<Vec<Vec<u8>>>,
) -> Result<(), String> {
    let mut patience = first;
    while tell(line, News::Message(receive(&mut stream, patience)?)) {
        let Ok(answers) = wait.recv() else {
            break;
        };
        for answer in answers {
            send(&mut stream, &answer)?;
        }
        patience = NEXT;
    }
    Ok(())
}

fn send(stream: &mut TcpStream, message: &[u8]) -> Result<(), String> {
    let length = u32::try_from(message.len()).map_err(|error| error.to_string())?;
    let bytes = [&length.to_be_bytes(), message].concat();
    let sent = stream
        .set_write_timeout(Some(FIRST))
        .and_then(|()| stream.write_all(&bytes));
    sent.map_err(|error| format!("the other side does not take a message: {error}"))
}

fn receive(stream: &mut TcpStream, patience: Duration) -> Result<Vec<u8>, String> {
    let until = Instant::now() + patience;
    let mut length = [0; 4];
    read(stream, &mut length, until)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > LARGEST_MESSAGE {
        return Err("the other side sends something else than messages".into());
    }
    let mut message = vec![0; length];
    read(stream, &mut message, until)?;
    Ok(message)
}

/// Reads until `bytes` is full. Whoever sends one byte after the other does not get more time.
fn read(stream: &mut TcpStream, mut bytes: &mut [u8], until: Instant) -> Result<(), String> {
    while !bytes.is_empty() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("the other side does not answer".into());
        }
        let read = stream
            .set_read_timeout(Some(left))
            .and_then(|()| stream.read(bytes));
        match read.map_err(|error| (error.kind(), error)) {
            Ok(0) | Err((ErrorKind::ConnectionReset, _)) => {
                return Err("the other side has ended the connection".into());
            }
            Ok(count) => bytes = &mut bytes[count..],
            Err((ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut, _)) => {}
            Err((_, error)) => return Err(error.to_string()),
        }
    }
    Ok(())
}

/// Where somebody's offers are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Address {
    /// On this computer, at this port.
    Here(u16),
    /// A name in the Tor network, and the port there.
    Onion(String, u16),
}

impl Address {
    pub fn read(text: &str) -> Result<Self, String> {
        let (host, port) = match text.split_once(':') {
            Some((host, port)) => (host, port.parse().ok().filter(|port| *port > 0)),
            None => (text, Some(PORT)),
        };
        let name = host.strip_suffix(".onion").unwrap_or_default();
        let onion = name.len() == 56 && name.bytes().all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7'));
        match port {
            Some(port) if host == "127.0.0.1" => Ok(Self::Here(port)),
            Some(port) if onion => Ok(Self::Onion(host.into(), port)),
            _ => Err(format!(
                "{text} is no address of offers: that is 56 letters and digits with .onion, or 127.0.0.1:PORT"
            )),
        }
    }
}

fn connect(address: &Address, tor: u16) -> Result<TcpStream, String> {
    let here = |port| {
        let place = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        TcpStream::connect_timeout(&place, FIRST).map_err(|error| format!("{place}: {error}"))
    };
    let (name, port) = match address {
        Address::Here(port) => return here(*port),
        Address::Onion(name, port) => (name, port),
    };
    let mut stream = here(tor).map_err(|error| format!("Tor does not answer at {error}"))?;
    let failed = |error: String| format!("Tor at 127.0.0.1:{tor}: {error}");
    let until = Instant::now() + TOR;
    // SOCKS version 5 (RFC 1928): without a login, and with the name of the other side instead of a number.
    let mut ask = |request: &[u8], answer: &mut [u8]| {
        let sent = stream.write_all(request).map_err(|error| error.to_string());
        sent.and_then(|()| read(&mut stream, answer, until))
            .map_err(failed)
    };
    let mut chosen = [0; 2];
    ask(&[5, 1, 0], &mut chosen)?;
    if chosen != [5, 0] {
        return Err(failed("this is something else than Tor".into()));
    }
    let length = u8::try_from(name.len()).map_err(|error| error.to_string())?;
    let request = [&[5, 1, 0, 3, length], name.as_bytes(), &port.to_be_bytes()].concat();
    let mut answer = [0; 4];
    ask(&request, &mut answer)?;
    if answer[..2] != [5, 0] {
        return Err(failed(format!(
            "it cannot reach {name} (code {:#04x})",
            answer[1]
        )));
    }
    // The rest says from where Tor connects: an address of 4 or 16 bytes or a name with its length in front, and then a
    // port. That does not matter, but it is in front of everything else.
    let mut rest = [0; 255 + 2];
    let length = match answer[3] {
        1 => 4,
        3 => {
            read(&mut stream, &mut rest[..1], until).map_err(failed)?;
            usize::from(rest[0])
        }
        4 => 16,
        _ => return Err(failed("an unknown answer".into())),
    };
    read(&mut stream, &mut rest[..length + 2], until).map_err(failed)?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Events = Receiver<(Line, News)>;

    fn events() -> (impl Fn(Line, News) -> bool + Clone + Send + 'static, Events) {
        let (events, wait) = channel();
        (move |line, news| events.send((line, news)).is_ok(), wait)
    }

    /// Listens somewhere, and gives the port.
    fn begin(greeting: &[u8]) -> (u16, Events) {
        let greeting = Arc::new(Mutex::new(greeting.to_vec()));
        loop {
            let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .unwrap()
                .local_addr()
                .unwrap();
            let (tell, events) = events();
            if listen(free.port(), greeting.clone(), tell).is_ok() {
                return (free.port(), events);
            }
        }
    }

    fn next(events: &Events) -> (Line, News) {
        events.recv_timeout(Duration::from_secs(20)).expect("no news")
    }

    fn message(events: &Events) -> (Line, Vec<u8>) {
        match next(events) {
            (line, News::Message(message)) => (line, message),
            (_, News::New(_)) => panic!("somebody new"),
            (_, News::Gone(why)) => panic!("gone: {why}"),
        }
    }

    fn end(events: &Events) -> (Line, String) {
        match next(events) {
            (line, News::Gone(why)) => (line, why),
            (_, News::New(_)) => panic!("somebody new"),
            (_, News::Message(message)) => panic!("{message:?}"),
        }
    }

    fn new(events: &Events) -> (Line, Answers) {
        match next(events) {
            (line, News::New(answers)) => (line, answers),
            _ => panic!("nobody new"),
        }
    }

    #[test]
    fn two_programs_talk() {
        let (port, theirs) = begin(b"offers");
        let (tell, own) = events();
        let (line, answers) = call(&Address::Here(port), 1, tell);
        let (other, their_answers) = new(&theirs);
        assert_ne!(line, other);
        assert_eq!(message(&own), (line, b"offers".to_vec()));
        let long = vec![7; LARGEST_MESSAGE];
        answers.send(vec![long.clone()]).unwrap();
        assert_eq!(message(&theirs), (other, long));
        their_answers
            .send(vec![b"one".to_vec(), Vec::new(), b"three".to_vec()])
            .unwrap();
        // Each message needs an answer, even if that is empty.
        for expected in [&b"one"[..], b""] {
            assert_eq!(message(&own), (line, expected.to_vec()));
            answers.send(Vec::new()).unwrap();
        }
        assert_eq!(message(&own).1, b"three");
        answers.send(vec![b"last".to_vec()]).unwrap();
        // Whoever drops the answers ends the connection.
        assert_eq!(message(&theirs).1, b"last");
        drop(their_answers);
        assert_eq!(end(&theirs), (other, String::new()));
        assert_eq!(
            end(&own),
            (line, "the other side has ended the connection".into())
        );
    }

    #[test]
    fn strange_connections_end() {
        let (port, events) = begin(b"");
        let connect = || {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream.read_exact(&mut [0; 4]).unwrap();
            stream
        };
        // Too long, a web browser, and an end in the middle
        for (bytes, why) in [
            (&(LARGEST_MESSAGE as u32 + 1).to_be_bytes()[..], "something else"),
            (b"GET / HTTP/1.1\r\n\r\n", "something else"),
            (&[0, 0, 0, 5, 1, 2], "has ended"),
            (&[0, 0], "has ended"),
        ] {
            let mut stream = connect();
            let (line, _answers) = new(&events);
            stream.write_all(bytes).unwrap();
            let _ = stream.shutdown(std::net::Shutdown::Write); // the other side can be faster
            let (gone, error) = end(&events);
            assert!(gone == line && error.contains(why), "{error}");
        }
        // Nobody else gets in while there are too many. Then it works again.
        let mut streams: Vec<_> = (0..MOST).map(|_| connect()).collect();
        let lines: Vec<_> = (0..MOST).map(|_| new(&events)).collect();
        let mut one_more = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        assert_eq!(one_more.read(&mut [0; 4]).unwrap_or(0), 0);
        drop(streams.pop());
        let (gone, _) = end(&events);
        assert!(lines.iter().any(|(line, _)| *line == gone));
        connect();
        new(&events);
    }

    #[test]
    fn addresses() {
        let name = format!("{}.onion", "ab234567".repeat(7));
        assert_eq!(Address::read(&name), Ok(Address::Onion(name.clone(), PORT)));
        assert_eq!(
            Address::read(&format!("{name}:80")),
            Ok(Address::Onion(name.clone(), 80))
        );
        assert_eq!(Address::read("127.0.0.1:5"), Ok(Address::Here(5)));
        assert_eq!(Address::read("127.0.0.1"), Ok(Address::Here(PORT)));
        for wrong in [
            "",
            "example.org",
            "192.168.0.1:80",
            "localhost:80",
            "127.0.0.1:0",
            "127.0.0.1:65536",
            "127.0.0.1:",
            "expyuzz4wqqyqhjn.onion", // the short names of the past
            &name.to_uppercase(),
            &name[1..],
            &format!("{name}:x"),
            &format!("x{name}"),
            &format!("x.{name}"),
            &format!("{name}."),
        ] {
            assert!(Address::read(wrong).is_err(), "{wrong}");
        }
    }

    /// Does what Tor does: checks the request, and connects to the port in it on this computer.
    fn tor(expected: &str, answer: &'static [u8]) -> u16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let expected = expected.to_owned();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (mut stream, mut hello) = (stream.unwrap(), [0; 3]);
                // Each question waits for its answer.
                stream.read_exact(&mut hello).unwrap();
                assert_eq!(hello, [5, 1, 0]);
                stream.write_all(&answer[..2]).unwrap();
                let mut request = vec![0; 5 + expected.len() + 2];
                if stream.read_exact(&mut request).is_err() {
                    continue;
                }
                let (name, port) = request[5..].split_at(expected.len());
                assert_eq!(&request[..5], [5, 1, 0, 3, 62]);
                assert_eq!(name, expected.as_bytes());
                stream.write_all(&answer[2..]).unwrap();
                let port = u16::from_be_bytes([port[0], port[1]]);
                let Ok(mut other) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)) else {
                    continue;
                };
                let (mut from, mut to) = (stream.try_clone().unwrap(), other.try_clone().unwrap());
                std::thread::spawn(move || std::io::copy(&mut from, &mut to));
                std::thread::spawn(move || std::io::copy(&mut other, &mut stream));
            }
        });
        port
    }

    #[test]
    fn others_are_found_through_tor() {
        let name = format!("{}.onion", "ab234567".repeat(7));
        let (port, _theirs) = begin(b"offers");
        let address = Address::Onion(name.clone(), port);
        let try_it = |answer| {
            let (tell, own) = events();
            let (_, _answers) = call(&address, tor(&name, answer), tell);
            match next(&own).1 {
                News::Message(message) => Ok(message),
                News::Gone(why) => Err(why),
                News::New(_) => panic!("somebody new"),
            }
        };
        assert_eq!(
            try_it(&[5, 0, 5, 0, 0, 1, 0, 0, 0, 0, 0, 0]),
            Ok(b"offers".to_vec())
        );
        let long = try_it(b"\x05\0\x05\0\0\x04\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        assert_eq!(long, Ok(b"offers".to_vec()));
        // Another program with the same protocol can answer with a name.
        for name in [&b""[..], b"localhost", &[b'x'; 255]] {
            let answer = [&[5, 0, 5, 0, 0, 3, name.len() as u8], name, &[0, 80]].concat();
            assert_eq!(try_it(answer.leak()), Ok(b"offers".to_vec()));
        }
        for (answer, why) in [
            (
                &[5, 0, 5, 0xf0, 0, 1, 0, 0, 0, 0, 0, 0][..],
                "cannot reach ab234567ab234567",
            ),
            (&[5, 255, 5, 0, 0, 1, 0, 0, 0, 0, 0, 0], "something else than Tor"),
            (b"HTTP/1.1 400 Bad Request\r\n\r\n", "something else than Tor"),
            (&[5, 0, 5, 0, 0, 2, 0, 0, 0, 0, 0, 0], "an unknown answer"),
        ] {
            let error = try_it(answer).unwrap_err();
            assert!(error.contains(why), "{error}");
        }
        // Tor does not run.
        let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap();
        let (tell, own) = events();
        call(&address, free.port(), tell);
        assert!(end(&own).1.starts_with("Tor does not answer at 127.0.0.1:"));
    }
}
