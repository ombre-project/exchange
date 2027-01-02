// SPDX-License-Identifier: BSD-3-Clause
//! The search for the blocks with a certain time, on chains with random times, and for events, in sources that allow
//! only some blocks at once.

use super::*;
use std::io::{BufRead, BufReader, Read as _, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

fn header(number: usize, time: u64) -> Value {
    json!({
        "number": format!("{number:#x}"),
        "hash": format!("0x{number:064x}"),
        "timestamp": format!("{time:#x}"),
        "baseFeePerGas": "0x1",
    })
}

/// A source that answers each request with this, whether it comes alone or in a list.
fn source(answer: impl Fn(&Value) -> Value + Send + 'static) -> Source {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let answer = move |request: &Value| {
        let mut answer = answer(request);
        answer["id"] = request["id"].clone();
        answer
    };
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(&stream);
        loop {
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body = match serde_json::from_slice(&body).unwrap() {
                Value::Array(requests) => {
                    assert!(requests.len() <= 16);
                    Value::Array(requests.iter().map(&answer).collect())
                }
                request => answer(&request),
            };
            // In one piece, because otherwise the other side waits a moment before it confirms the first one.
            let body = body.to_string();
            let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            (&stream).write_all(answer.as_bytes()).unwrap();
        }
    });
    Source::new(None, &url, 1).unwrap()
}

/// A source for a chain whose blocks have these times. It knows only headers, and counts how many it has shown.
fn chain(times: Vec<u64>, count: Arc<Mutex<u32>>) -> Source {
    source(move |request| {
        assert_eq!(request["method"], "eth_getBlockByNumber");
        *count.lock().unwrap() += 1;
        let number = abi::small_quantity(&request["params"][0]).unwrap() as usize;
        json!({"result": times.get(number).map(|time| header(number, *time))})
    })
}

#[test]
fn the_blocks_with_a_time_are_found() {
    let mut random = 7u64;
    let mut next = |below: u64| {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (random >> 33) % below
    };
    // How long the chain is, and how much time passes between two blocks at most. 60 blocks can have the same time, as
    // when a sequencer's clock stands still, or some hours can pass, as when it does not work.
    for (length, pause) in [
        (1, 2),
        (2, 2),
        (17, 2),
        (300, 1),
        (300, 2),
        (5000, 3),
        (5000, 20),
        (300, 30_000),
    ] {
        let mut time = 1_800_000_000;
        let mut times = Vec::new();
        while times.len() < length {
            let same = if next(100) == 0 { next(60) as usize } else { 0 };
            times.extend(vec![time; same + 1]);
            time += next(pause);
        }
        let last = times.len() - 1;
        let count = Arc::new(Mutex::new(0));
        let mut source = chain(times.clone(), count.clone());
        let newest = Block::read(&header(last, times[last])).unwrap();
        for number in (0..=last).step_by(1 + last / 40).chain([last]) {
            let wanted = times[number];
            let first = times.iter().position(|time| *time == wanted).unwrap() as u64;
            let end = times.iter().rposition(|time| *time == wanted).unwrap() as u64;
            assert_eq!(
                source.blocks_at(wanted, &newest),
                Ok((first, end)),
                "block {number} of {length}"
            );
            // One to begin with. Then two searches with four rounds each, because every round leaves a sixteenth.
            let shown = std::mem::take(&mut *count.lock().unwrap());
            assert!(
                shown <= 1 + 2 * 4 * 16,
                "{shown} headers for block {number} of {length}"
            );
        }
        // Nothing has such a time.
        for wrong in [0, times[0] - 1, times[last] + 1, u64::MAX] {
            assert!(source.blocks_at(wrong, &newest).is_err(), "{wrong}");
        }
    }
}

#[test]
fn events_are_found_however_few_blocks_a_source_allows() {
    const CONTRACT: EvmAddress = [7; 20];
    const FROM: u64 = 100;
    const TO: u64 = 1500;
    let places = [100, 101, 163, 163, 1499, 1500, 1501];
    for limit in [0, 1, 2, 3, 7, 100, 1400, 1401, 1_000_000] {
        let requests = Arc::new(Mutex::new(0));
        let count = requests.clone();
        let mut source = source(move |request| {
            assert_eq!(request["method"], "eth_getLogs");
            *count.lock().unwrap() += 1;
            let filter = &request["params"][0];
            let [from, to] = ["fromBlock", "toBlock"].map(|name| abi::small_quantity(&filter[name]).unwrap());
            assert!(FROM <= from && from <= to && to <= TO, "from {from} to {to}");
            if to - from + 1 > limit {
                return json!({"error": {"code": -32600, "message": "too many blocks"}});
            }
            let here = places.iter().filter(|place| (from..=to).contains(place));
            let event = |place: &u64| {
                let topic = abi::word_of(u128::from(*place));
                json!({
                    "address": hex(&CONTRACT), "topics": [hex(&topic)], "data": "0x",
                    "blockNumber": format!("{place:#x}"),
                })
            };
            json!({"result": here.map(event).collect::<Vec<_>>()})
        });
        if limit == 0 {
            // It refuses everything. The program does not try that for long.
            let error = source.events(&CONTRACT, &json!([]), FROM, TO).err().unwrap();
            assert!(error.0.ends_with("too many blocks (-32600)"), "{error}");
            assert!((10..15).contains(&*requests.lock().unwrap()));
            continue;
        }
        let (mut found, mut next) = (Vec::new(), FROM);
        while next <= TO {
            *requests.lock().unwrap() = 0;
            let (events, last) = source.events(&CONTRACT, &json!([]), next, TO).unwrap();
            assert!(last >= next && *requests.lock().unwrap() <= REQUESTS);
            assert!(
                last == TO || last - next >= limit * 19,
                "{limit}: only from {next} to {last}"
            );
            for event in events {
                assert_eq!(abi::number(&event.topics[0]), Some(event.block.into()));
                found.push(event.block);
            }
            next = last + 1;
        }
        assert_eq!(found, places[..6], "{limit} blocks at once");
    }
}

#[test]
fn an_event_that_nobody_asked_for_is_an_error() {
    const CONTRACT: EvmAddress = [7; 20];
    let good = json!({"address": hex(&CONTRACT), "topics": [], "data": "0x", "blockNumber": "0x5"});
    let read = |field: &str, value: Value| {
        let mut event = good.clone();
        event[field] = value;
        let mut source = source(move |_| json!({"result": [event]}));
        source.events(&CONTRACT, &json!([]), 4, 6).is_ok()
    };
    for (field, value, expected) in [
        ("blockNumber", json!("0x4"), true),
        ("blockNumber", json!("0x6"), true),
        ("blockNumber", json!("0x3"), false),
        ("blockNumber", json!("0x7"), false),
        ("blockNumber", Value::Null, false),
        ("address", json!(hex(&[8; 20])), false),
        ("topics", json!(["0x1"]), false),
        ("topics", Value::Null, false),
        ("data", json!("0x12"), false),
    ] {
        assert_eq!(read(field, value.clone()), expected, "{field}: {value}");
    }
}

#[test]
fn a_block_needs_possible_numbers() {
    let good = header(5, 7);
    assert!(Block::read(&good).is_some());
    let most = format!("{:#x}", (1u64 << 48) - 1);
    let more = format!("{:#x}", 1u64 << 48);
    for (field, value, expected) in [
        ("number", json!(most), true),
        ("number", json!(more), false),
        ("timestamp", json!(most), true),
        ("timestamp", json!(more), false),
        ("timestamp", json!("0x"), false),
        ("timestamp", json!("7"), false),
        ("timestamp", json!("0x-7"), false),
        ("timestamp", json!("0x+7"), false),
        ("hash", json!("0x12"), false),
        ("hash", json!(format!("0x{}", "g".repeat(64))), false),
        ("baseFeePerGas", json!(format!("0x{}", "f".repeat(64))), true),
        ("baseFeePerGas", json!(format!("0x{}", "f".repeat(65))), false),
        ("baseFeePerGas", Value::Null, false),
    ] {
        let mut block = good.clone();
        block[field] = value;
        assert_eq!(
            Block::read(&block).is_some(),
            expected,
            "{field}: {}",
            block[field]
        );
    }
}
