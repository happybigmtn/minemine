//! The browser gateway's limits as the open internet meets them, on real sockets: a client that
//! opens connections and sends nothing, a client that forges the proxy's header, and a client
//! that sends its request's head one byte at a time (docs/build/PHONE.md, "The gateway's limits").
//! Polite agents also share persistent sockets, and five addresses at their share cap must leave
//! a sixth address a place.
use mine_core::Json;
use mine_gateway::{hub::Hub, ws::WebLimits};
use mine_node::{local::Local, sim::Sim};
use std::{
    io::{BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{Arc, Barrier, Mutex},
    thread,
    time::{Duration, Instant},
};

fn gateway(limits: WebLimits) -> u16 {
    let local = Local {
        validators: 4,
        players: 4,
        base_port: 0,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
    };
    let hub = Hub::new(Sim::new(local).chain.clone());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    hub.serve_web_with(listener, limits);
    port
}

fn devnet_limits() -> WebLimits {
    let devnet = concat!(env!("CARGO_MANIFEST_DIR"), "/../../client/scripts/devnet.sh");
    let script = match std::fs::read_to_string(devnet) {
        Ok(script) => script,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            include_str!("fixtures/devnet-web-limits.txt").to_owned()
        }
        Err(error) => panic!("Read the devnet gateway limits: {error}"),
    };
    let flag = |name: &str| {
        let start = script.find(name).unwrap();
        script[start..]
            .split_whitespace()
            .nth(1)
            .unwrap()
            .trim_matches('"')
            .to_string()
    };
    WebLimits {
        connections: flag("--web-connections").parse().unwrap(),
        per_address: flag("--web-per-address").parse().unwrap(),
        opens_per_ten_seconds: flag("--web-opens-per-ten-seconds").parse().unwrap(),
        forwarded_by: Vec::new(),
        allow_ips: Vec::new(),
    }
}

struct PooledSocket {
    out: TcpStream,
    reader: BufReader<TcpStream>,
}

impl PooledSocket {
    fn open(port: u16) -> PooledSocket {
        let (answer, out) = upgrade_stream(port, &[]);
        assert!(answer.starts_with("HTTP/1.1 101"), "answered {answer:?}");
        out.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let reader = BufReader::new(out.try_clone().unwrap());
        PooledSocket { out, reader }
    }

    fn describe(&mut self, id: usize) -> Json {
        let ask = format!("{{\"t\":\"describe\",\"id\":{id}}}");
        self.out.write_all(&masked_text(ask.as_bytes())).unwrap();
        let mut head = [0u8; 2];
        self.reader.read_exact(&mut head).unwrap();
        assert_eq!(head[1] & 0x80, 0, "a server's frames are not masked");
        let len = match head[1] {
            126 => {
                let mut ext = [0u8; 2];
                self.reader.read_exact(&mut ext).unwrap();
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                self.reader.read_exact(&mut ext).unwrap();
                u64::from_be_bytes(ext) as usize
            }
            n => n as usize,
        };
        let mut payload = vec![0u8; len];
        self.reader.read_exact(&mut payload).unwrap();
        Json::parse(std::str::from_utf8(&payload).unwrap()).unwrap()
    }
}

fn masked_text(payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() < 126);
    let mask = [1u8, 2, 3, 4];
    let mut bytes = vec![0x81, 0x80 | payload.len() as u8];
    bytes.extend_from_slice(&mask);
    bytes.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    bytes
}

#[test]
fn devnet_accepts_pooled_polite_agents_behind_one_address() {
    let port = gateway(devnet_limits());
    let pool: Vec<_> = (0..4)
        .map(|_| Arc::new(Mutex::new(PooledSocket::open(port))))
        .collect();
    let barrier = Arc::new(Barrier::new(100));
    let agents: Vec<_> = (0..100)
        .map(|agent| {
            let barrier = barrier.clone();
            let socket = pool[agent % pool.len()].clone();
            thread::spawn(move || {
                barrier.wait();
                (0..4)
                    .map(|request| {
                        let id = agent * 4 + request;
                        let reply = socket.lock().unwrap().describe(id);
                        assert_eq!(reply.get("id").and_then(Json::as_int), Some(id as i64));
                        reply
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    for (agent, replies) in agents.into_iter().enumerate() {
        for (request, reply) in replies.join().unwrap().into_iter().enumerate() {
            assert_eq!(
                reply.get("t").and_then(Json::as_str),
                Some("describe"),
                "agent {agent}, request {request}: {reply:?}"
            );
        }
    }
}

/// What the gateway sends first on `stream` within `wait`, as text; empty if nothing came.
fn first_answer(stream: &mut TcpStream, wait: Duration) -> String {
    stream.set_read_timeout(Some(wait)).unwrap();
    let mut buf = [0u8; 512];
    match stream.read(&mut buf) {
        Ok(n) => String::from_utf8_lossy(&buf[..n]).into_owned(),
        Err(_) => String::new(),
    }
}

fn upgrade_stream(port: u16, forwarded: &[&str]) -> (String, TcpStream) {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let mut head = String::from("GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n");
    for line in forwarded {
        head.push_str(&format!("X-Forwarded-For: {line}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    let answer = first_answer(&mut stream, Duration::from_secs(3));
    (answer, stream)
}

fn upgrade(port: u16, forwarded: &[&str]) -> String {
    let (answer, stream) = upgrade_stream(port, forwarded);
    // Held open, as a phone holds its socket.
    std::mem::forget(stream);
    answer
}

fn http(port: u16, request: &str) -> (String, String) {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    (head.to_string(), body.to_string())
}

fn post_stats(port: u16, id: u32, forwarded: &[&str]) -> (String, Json) {
    let ask = format!("{{\"t\":\"stats\",\"id\":{id}}}");
    let mut request = format!(
        "POST / HTTP/1.1\r\nHost: gateway\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        ask.len()
    );
    for line in forwarded {
        request.push_str(&format!("X-Forwarded-For: {line}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(&ask);
    let (head, body) = http(port, &request);
    (head, Json::parse(&body).expect("the answer is JSON"))
}

#[test]
fn five_addresses_at_their_share_cap_cannot_starve_a_sixth() {
    let port = gateway(WebLimits {
        connections: 50,
        per_address: 48,
        opens_per_ten_seconds: 0,
        forwarded_by: vec![Ipv4Addr::LOCALHOST.into()],
        allow_ips: Vec::new(),
    });
    let mut held = Vec::new();
    for address in 1..=5 {
        let forwarded = format!("203.0.113.{address}");
        let mut accepted = 0;
        for _ in 0..6 {
            let (answer, stream) = upgrade_stream(port, &[&forwarded]);
            if answer.starts_with("HTTP/1.1 101") {
                accepted += 1;
                held.push(stream);
            } else {
                assert!(answer.starts_with("HTTP/1.1 429"), "answered {answer:?}");
            }
        }
        assert_eq!(accepted, 5, "address {forwarded} exceeded its 10% share");
    }
    let (answer, stream) = upgrade_stream(port, &["203.0.113.6"]);
    assert!(
        answer.starts_with("HTTP/1.1 101"),
        "sixth address: {answer:?}"
    );
    held.push(stream);
}

#[test]
fn connections_that_send_nothing_count_against_their_address_at_once() {
    let port = gateway(WebLimits {
        connections: 80,
        per_address: 2,
        opens_per_ten_seconds: 0,
        forwarded_by: Vec::new(),
        allow_ips: Vec::new(),
    });
    let mut idle: Vec<TcpStream> = (0..2)
        .map(|_| TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap())
        .collect();
    thread::sleep(Duration::from_millis(200));
    // A third from the same address is turned away before it sends a byte, so that one address
    // cannot hold the gateway's places with sockets that never speak.
    let mut third = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let answer = first_answer(&mut third, Duration::from_secs(2));
    assert!(answer.starts_with("HTTP/1.1 429"), "answered {answer:?}");
    idle.clear();
}

#[test]
fn a_client_cannot_choose_its_address_with_a_header_of_its_own() {
    // The peer is the proxy; the proxy's line is the last. A client's own line before it is not
    // the address the limit counts.
    let port = gateway(WebLimits {
        connections: 8,
        per_address: 1,
        opens_per_ten_seconds: 0,
        forwarded_by: vec![Ipv4Addr::LOCALHOST.into()],
        allow_ips: Vec::new(),
    });
    let first = upgrade(port, &["6.6.6.6", "203.0.113.9"]);
    assert!(first.starts_with("HTTP/1.1 101"), "answered {first:?}");
    let second = upgrade(port, &["7.7.7.7", "203.0.113.9"]);
    assert!(second.starts_with("HTTP/1.1 429"), "answered {second:?}");
    // Another client behind the same proxy is still let in.
    let other = upgrade(port, &["198.51.100.4"]);
    assert!(other.starts_with("HTTP/1.1 101"), "answered {other:?}");
}

#[test]
fn http_reads_keep_their_client_window_when_every_answer_closes() {
    let port = gateway(WebLimits::default());
    for id in 1..=200 {
        let (head, reply) = post_stats(port, id, &[]);
        assert!(head.starts_with("HTTP/1.1 200"), "read {id}: {head}");
        assert_eq!(reply.get("t").and_then(Json::as_str), Some("stats"));
    }
    let (head, reply) = post_stats(port, 201, &[]);
    assert!(head.starts_with("HTTP/1.1 429"), "read 201: {head}");
    assert_eq!(reply.get("t").and_then(Json::as_str), Some("refused"));
    assert_eq!(
        reply.get("code").and_then(Json::as_str),
        Some("gateway/quota")
    );
    assert_eq!(reply.get("id").and_then(Json::as_int), Some(201));
}

#[test]
fn an_allowlisted_address_is_not_read_quota_limited_across_http_connections() {
    let port = gateway(WebLimits {
        allow_ips: vec![Ipv4Addr::LOCALHOST.into()],
        ..WebLimits::default()
    });
    for id in 1..=260 {
        let (head, reply) = post_stats(port, id, &[]);
        assert!(head.starts_with("HTTP/1.1 200"), "read {id}: {head}");
        assert_eq!(reply.get("t").and_then(Json::as_str), Some("stats"));
    }
}

#[test]
fn a_trusted_proxys_forwarded_clients_have_independent_read_windows() {
    let trusted: std::net::IpAddr = "198.51.100.10".parse().unwrap();
    let port = gateway(WebLimits {
        connections: 0,
        per_address: 0,
        opens_per_ten_seconds: 0,
        forwarded_by: vec![Ipv4Addr::LOCALHOST.into()],
        allow_ips: vec![trusted],
    });
    let first = ["6.6.6.6, 203.0.113.7"];
    for id in 1..=200 {
        let (head, reply) = post_stats(port, id, &first);
        assert!(head.starts_with("HTTP/1.1 200"), "first read {id}: {head}");
        assert_eq!(reply.get("t").and_then(Json::as_str), Some("stats"));
    }
    let (head, reply) = post_stats(port, 201, &first);
    assert!(
        head.starts_with("HTTP/1.1 429"),
        "first client's 201st read: {head}"
    );
    assert_eq!(
        reply.get("code").and_then(Json::as_str),
        Some("gateway/quota")
    );
    // The last hop named the client, so a different last hop has its own window.
    let second = ["6.6.6.6, 203.0.113.8"];
    let (head, reply) = post_stats(port, 202, &second);
    assert!(head.starts_with("HTTP/1.1 200"), "second client: {head}");
    assert_eq!(reply.get("t").and_then(Json::as_str), Some("stats"));
    // An allowlisted forwarded client is exempt even though the proxy itself is not.
    let internal = ["6.6.6.6, 198.51.100.10"];
    for id in 203..=420 {
        let (head, reply) = post_stats(port, id, &internal);
        assert!(
            head.starts_with("HTTP/1.1 200"),
            "allowlisted read {id}: {head}"
        );
        assert_eq!(reply.get("t").and_then(Json::as_str), Some("stats"));
    }
}

#[test]
fn a_head_sent_a_byte_at_a_time_is_cut_off_at_one_deadline() {
    let port = gateway(WebLimits::default());
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let began = Instant::now();
    let request = b"GET / HTTP/1.1\r\nHost: xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
    // A byte every second, each well inside a per-read timeout; the whole head has ten seconds.
    for byte in request.iter() {
        if stream.write_all(&[*byte]).is_err() {
            break;
        }
        thread::sleep(Duration::from_secs(1));
        stream
            .set_read_timeout(Some(Duration::from_millis(1)))
            .unwrap();
        let mut buf = [0u8; 256];
        match stream.read(&mut buf) {
            // The gateway answered or closed: the deadline held.
            Ok(_) => break,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => break,
        }
        assert!(
            began.elapsed() < Duration::from_secs(13),
            "the gateway still waited for the head after {:?}",
            began.elapsed()
        );
    }
    assert!(began.elapsed() < Duration::from_secs(13));
}

fn tcp_gateway_with_limits(limits: WebLimits) -> u16 {
    let local = Local {
        validators: 4,
        players: 4,
        base_port: 0,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
    };
    let hub = Hub::new(Sim::new(local).chain.clone());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    hub.serve_with_limits(listener, limits);
    port
}

fn tcp_gateway() -> u16 {
    tcp_gateway_with_limits(WebLimits::default())
}

fn assert_raw_tcp_rejected(port: u16) {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut byte = [0u8; 1];
    match stream.read(&mut byte) {
        Ok(0) => {}
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
        other => panic!("an over-limit raw TCP connection was not closed at once: {other:?}"),
    }
}

fn assert_raw_tcp_stats(port: u16) -> TcpStream {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream.write_all(b"{\"t\":\"stats\"}\n").unwrap();
    let mut answer = String::new();
    while !answer.ends_with('\n') {
        let mut buf = [0u8; 2048];
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0, "the gateway closed before answering stats");
        answer.push_str(std::str::from_utf8(&buf[..n]).unwrap());
    }
    assert!(answer.contains("\"t\":\"stats\""), "answered {answer:?}");
    stream
}

#[test]
fn raw_tcp_connections_past_the_total_cap_are_closed_before_a_thread() {
    let port = tcp_gateway_with_limits(WebLimits {
        connections: 1,
        per_address: 0,
        opens_per_ten_seconds: 0,
        forwarded_by: Vec::new(),
        allow_ips: Vec::new(),
    });
    let _held = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    thread::sleep(Duration::from_millis(200));
    assert_raw_tcp_rejected(port);
}

#[test]
fn raw_tcp_connections_past_the_per_address_cap_are_closed_before_a_thread() {
    let port = tcp_gateway_with_limits(WebLimits {
        connections: 20,
        per_address: 1,
        opens_per_ten_seconds: 0,
        forwarded_by: Vec::new(),
        allow_ips: Vec::new(),
    });
    let _held = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    thread::sleep(Duration::from_millis(200));
    assert_raw_tcp_rejected(port);
}

#[test]
fn raw_tcp_allowlisted_addresses_skip_address_caps_but_not_the_total_cap() {
    let port = tcp_gateway_with_limits(WebLimits {
        connections: 2,
        per_address: 1,
        opens_per_ten_seconds: 1,
        forwarded_by: Vec::new(),
        allow_ips: vec![Ipv4Addr::LOCALHOST.into()],
    });
    // With connections 2 the share cap is also one place, so the second accepted socket proves
    // the allowlist exempts the share, per-address and opening caps together.
    let _first = assert_raw_tcp_stats(port);
    let _second = assert_raw_tcp_stats(port);
    assert_raw_tcp_rejected(port);
}

#[test]
fn raw_tcp_opening_storms_are_closed_before_a_thread_even_after_sockets_close() {
    let port = tcp_gateway_with_limits(WebLimits {
        connections: 20,
        per_address: 0,
        opens_per_ten_seconds: 1,
        forwarded_by: Vec::new(),
        allow_ips: Vec::new(),
    });
    {
        let _first = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        thread::sleep(Duration::from_millis(200));
    }
    assert_raw_tcp_rejected(port);
}

/// The TCP front's request lines are bounded (`hub::MAX_LINE`): a line past it ends the
/// connection, so one connection cannot make the gateway hold an unbounded line in memory.
#[test]
fn a_tcp_request_line_is_bounded() {
    let port = tcp_gateway();
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    // Whitespace alone parses to nothing; a line far past any bound is closed unread.
    let mut oversize = vec![b' '; 1024 * 1024];
    oversize.push(b'\n');
    stream.write_all(&oversize).unwrap();
    stream.write_all(b"{\"t\":\"describe\"}\n").unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut buf = [0u8; 4096];
    match stream.read(&mut buf) {
        Ok(0) | Err(_) => {}
        Ok(n) => panic!("the gateway answered a line past MAX_LINE: {:?}", &buf[..n]),
    }
}
