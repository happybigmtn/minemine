//! The gateway as a browser reaches it: WebSocket and plain HTTP on a real socket, against a
//! hub fed real certified blocks.
use commonware_codec::Encode;
use commonware_consensus::{
    simplex::types::{Finalization, Finalize, Proposal},
    types::{Epoch, Round, View},
};
use commonware_cryptography::Signer as _;
use commonware_parallel::Sequential;
use commonware_utils::non_empty;
use mine_core::{hex, parse_hex, Json};
use mine_gateway::{
    hub::{Hub, MAX_WATCH},
    light::{Anchor, Light},
    ws::{accept_key, frame, MAX_MESSAGE},
};
use mine_node::{
    app::{Published, Sink},
    exec::account_key,
    kcodec,
    local::Local,
    sim::Sim,
    types::{key_of, Block, Digest, Scheme},
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::Arc,
    time::Duration,
};

fn local() -> Local {
    Local {
        validators: 4,
        players: 24,
        base_port: 0,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
    }
}

struct World {
    sim: Sim,
    signers: Vec<Scheme>,
    hub: Arc<Hub>,
    port: u16,
}

fn world() -> World {
    let local = local();
    let (output, shares) = local.deal();
    let sim = Sim::new(local.clone());
    let ns = mine_node::types::consensus_namespace_for(&sim.chain.config.chain_id);
    let signers = shares
        .into_iter()
        .map(|(_, share)| {
            Scheme::signer(
                &ns,
                local.validator_set(),
                output.public().clone(),
                share,
            )
            .unwrap()
        })
        .collect();
    let hub = Hub::new(sim.chain.clone());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    hub.serve_web(listener);
    World {
        sim,
        signers,
        hub,
        port,
    }
}

impl World {
    fn certify(&self, block: &Block) -> Vec<u8> {
        let round = Round::new(Epoch::new(block.term), View::new(block.view));
        let proposal = Proposal::new(round, View::new(block.parent_view), block.digest());
        let votes: Vec<Finalize<Scheme, Digest>> = self.signers[..3]
            .iter()
            .map(|s| Finalize::sign(s, proposal.clone()).unwrap())
            .collect();
        Finalization::from_finalizes(&self.signers[0], non_empty![@&votes], &Sequential)
            .unwrap()
            .encode()
            .to_vec()
    }

    fn step(&mut self) -> Block {
        let outcome = self.sim.block(200, Vec::new());
        let block = self.sim.last.clone().unwrap();
        self.hub.publish(Published {
            digest: block.digest(),
            certificate: Some(self.certify(&block)),
            chain: Arc::new(self.sim.chain.clone()),
            outcome: Arc::new(outcome),
            block: Arc::new(block.clone()),
        });
        block
    }
}

/// A browser's side of a WebSocket, by hand.
struct Socket {
    out: TcpStream,
    reader: BufReader<TcpStream>,
}

impl Socket {
    fn open(port: u16) -> Socket {
        let mut out = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        out.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        out.write_all(
            b"GET / HTTP/1.1\r\nHost: gateway\r\nOrigin: https://app.example\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        )
        .unwrap();
        let mut reader = BufReader::new(out.try_clone().unwrap());
        let mut head = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        assert!(head.contains(&format!(
            "Sec-WebSocket-Accept: {}",
            accept_key("dGhlIHNhbXBsZSBub25jZQ==")
        )));
        Socket { out, reader }
    }

    fn send_raw(&mut self, fin: bool, opcode: u8, payload: &[u8]) {
        self.out
            .write_all(&masked_frame(fin, opcode, payload))
            .unwrap();
    }

    fn send(&mut self, message: Json) {
        self.send_raw(true, 1, message.canonical().as_bytes());
    }

    /// The next frame: its opcode and payload. None when the server has closed.
    fn frame(&mut self) -> Option<(u8, Vec<u8>)> {
        let mut head = [0u8; 2];
        self.reader.read_exact(&mut head).ok()?;
        assert_eq!(head[1] & 0x80, 0, "a server's frames are not masked");
        let len = match head[1] {
            126 => {
                let mut ext = [0u8; 2];
                self.reader.read_exact(&mut ext).ok()?;
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                self.reader.read_exact(&mut ext).ok()?;
                u64::from_be_bytes(ext) as usize
            }
            n => n as usize,
        };
        let mut payload = vec![0u8; len];
        self.reader.read_exact(&mut payload).ok()?;
        Some((head[0] & 0x0F, payload))
    }

    fn recv(&mut self) -> Json {
        let (opcode, payload) = self.frame().expect("the server answers");
        assert_eq!(opcode, 1);
        Json::parse(std::str::from_utf8(&payload).unwrap()).unwrap()
    }
}

fn masked_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mask = [1u8, 2, 3, 4];
    let mut bytes = vec![if fin { 0x80 } else { 0 } | opcode];
    if payload.len() < 126 {
        bytes.push(0x80 | payload.len() as u8);
    } else {
        bytes.push(0x80 | 126);
        bytes.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    bytes.extend_from_slice(&mask);
    bytes.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    bytes
}

fn str_of<'a>(json: &'a Json, key: &str) -> &'a str {
    json.get(key).and_then(Json::as_str).unwrap_or("")
}

fn http(port: u16, request: &str) -> (String, String) {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    (head.to_string(), body.to_string())
}

#[test]
fn a_buffered_submit_overtakes_a_read_on_the_raw_socket() {
    let hub = Hub::new(Sim::new(local()).chain.clone());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    hub.serve(listener);
    let mut out = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    out.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut reader = BufReader::new(out.try_clone().unwrap());
    out.write_all(b"{\"t\":\"describe\"}\n{\"t\":\"submit\",\"tx\":\"bad\"}\n")
        .unwrap();
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    assert_eq!(str_of(&Json::parse(&first).unwrap(), "t"), "refused");
    let mut second = String::new();
    reader.read_line(&mut second).unwrap();
    assert_eq!(str_of(&Json::parse(&second).unwrap(), "t"), "describe");
}

#[test]
fn a_buffered_submit_overtakes_a_read_on_the_websocket() {
    let w = world();
    let mut socket = Socket::open(w.port);
    let mut batch = masked_frame(true, 1, b"{\"t\":\"describe\",\"id\":1}");
    batch.extend_from_slice(&masked_frame(
        true,
        1,
        b"{\"t\":\"submit\",\"tx\":\"bad\",\"id\":2}",
    ));
    socket.out.write_all(&batch).unwrap();
    let first = socket.recv();
    assert_eq!(str_of(&first, "t"), "refused");
    assert_eq!(first.get("id").and_then(Json::as_int), Some(2));
    let second = socket.recv();
    assert_eq!(str_of(&second, "t"), "describe");
    assert_eq!(second.get("id").and_then(Json::as_int), Some(1));
}

#[test]
fn a_browser_asks_and_is_answered_over_a_websocket_with_its_own_ids() {
    let w = world();
    let mut socket = Socket::open(w.port);
    socket.send(Json::obj([
        ("t", Json::from("describe")),
        ("id", Json::Int(7)),
    ]));
    let about = socket.recv();
    assert_eq!(str_of(&about, "t"), "describe");
    assert_eq!(about.get("id").and_then(Json::as_int), Some(7));
    // The description is the one a light client checks, whichever front served it.
    let anchor = Light::anchor_of(&w.sim.local.genesis()).unwrap();
    assert_eq!(Anchor::decode(&anchor.encode()), Some(anchor.clone()));
    Light::from_anchor(&anchor)
        .description(&about)
        .expect("the description is this chain's");
    // An id may be text. A request the hub has no answer for is refused, with its id, so that
    // a page never waits for an answer that will not come.
    socket.send(Json::obj([
        ("t", Json::from("account")),
        ("id", Json::from("a-1")),
    ]));
    let refused = socket.recv();
    assert_eq!(str_of(&refused, "t"), "refused");
    assert_eq!(str_of(&refused, "code"), "gateway/bad-request");
    assert_eq!(str_of(&refused, "id"), "a-1");
    socket.send_raw(true, 1, b"not json");
    assert_eq!(str_of(&socket.recv(), "code"), "gateway/bad-request");
    // A transaction that is not one is refused as the TCP front refuses it.
    socket.send(Json::obj([
        ("t", Json::from("submit")),
        ("tx", Json::from("0x00")),
        ("id", Json::Int(8)),
    ]));
    let refused = socket.recv();
    assert_eq!(str_of(&refused, "code"), "gateway/bad-transaction");
    assert_eq!(refused.get("id").and_then(Json::as_int), Some(8));
    // A message in two fragments is one message, and a ping is answered with its payload.
    let text = Json::obj([("t", Json::from("handoffs")), ("id", Json::Int(9))]).canonical();
    let (a, b) = text.as_bytes().split_at(10);
    socket.send_raw(false, 1, a);
    socket.send_raw(true, 0, b);
    assert_eq!(str_of(&socket.recv(), "t"), "handoffs");
    socket.send_raw(true, 9, b"still there?");
    assert_eq!(socket.frame(), Some((10, b"still there?".to_vec())));
    // A frame that is not masked ends the connection, with a closing frame.
    socket.out.write_all(&frame(1, b"{}")).unwrap();
    assert_eq!(socket.frame().map(|f| f.0), Some(8));
    assert_eq!(socket.frame(), None);
}

#[test]
fn a_subscriber_is_streamed_blocks_with_the_leaves_it_watches_proven() {
    let mut w = world();
    let anchor = Light::anchor_of(&w.sim.local.genesis()).unwrap();
    let mut light = Light::from_anchor(&anchor);
    let player = key_of(&w.sim.local.player_key(2).public_key());
    let stranger = [9u8; 32];
    let mut socket = Socket::open(w.port);
    // More keys than a subscription may watch: the first few are kept.
    let mut watch = vec![
        Json::from(hex(&account_key(&player))),
        Json::from(hex(&account_key(&stranger))),
    ];
    watch.extend((0..MAX_WATCH).map(|i| Json::from(hex(&[b'x', i as u8]))));
    socket.send(Json::obj([
        ("t", Json::from("sub")),
        ("full", Json::Bool(true)),
        ("watch", Json::Arr(watch)),
        ("id", Json::Int(1)),
    ]));
    let ack = socket.recv();
    assert_eq!(str_of(&ack, "t"), "subscribed");
    assert_eq!(ack.get("id").and_then(Json::as_int), Some(1));
    for _ in 0..3 {
        let block = w.step();
        let message = socket.recv();
        assert_eq!(str_of(&message, "t"), "block");
        assert!(message.get("id").is_none());
        let bytes = parse_hex(str_of(&message, "block")).unwrap();
        assert_eq!(bytes, block.encode());
        let certificate = parse_hex(str_of(&message, "certificate")).unwrap();
        light.block(&bytes, Some(&certificate)).unwrap();
        let watched = message.get("watched").and_then(Json::as_arr).unwrap();
        assert_eq!(watched.len(), MAX_WATCH);
        // The player's account, proven under the block's own root; and the stranger's absence.
        let proof = |entry: &Json| parse_hex(str_of(entry, "proof")).unwrap();
        let leaf = parse_hex(str_of(&watched[0], "leaf")).unwrap();
        light
            .read(
                block.height,
                &account_key(&player),
                Some(&leaf),
                &proof(&watched[0]),
            )
            .expect("the account is proven");
        let (_, mine, ..) = kcodec::read_account_head(&leaf).unwrap();
        assert_eq!(
            mine,
            w.sim.chain.kernel.accounts[&mine_kernel::AccountId(player)].mine
        );
        assert!(watched[1].get("leaf").unwrap().is_null());
        light
            .read(
                block.height,
                &account_key(&stranger),
                None,
                &proof(&watched[1]),
            )
            .expect("the absence is proven");
    }
    assert_eq!(light.certificates, 3);
    // The TCP front's subscribers are not told to watch anything they did not ask for.
    socket.send(Json::obj([("t", Json::from("sub"))]));
    assert_eq!(str_of(&socket.recv(), "t"), "subscribed");
    w.step();
    let message = socket.recv();
    assert!(message.get("watched").is_none());
    assert!(message.get("block").is_none());
}

#[test]
fn a_page_on_another_origin_may_ask_over_http() {
    let mut w = world();
    w.step();
    // The preflight a browser sends before a POST with a JSON body from another origin.
    let (head, body) = http(
        w.port,
        "OPTIONS /rpc HTTP/1.1\r\nHost: gateway\r\nOrigin: https://app.example\r\nAccess-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: content-type\r\n\r\n",
    );
    assert!(head.starts_with("HTTP/1.1 204"), "{head}");
    assert!(head.contains("Access-Control-Allow-Origin: *"));
    assert!(head.contains("Access-Control-Allow-Methods: GET, POST, OPTIONS"));
    assert!(head.contains("Access-Control-Allow-Headers: content-type"));
    assert_eq!(body, "");
    // One request, one answer, readable from any origin.
    let player = hex(&key_of(&w.sim.local.player_key(2).public_key()));
    let ask = Json::obj([
        ("t", Json::from("balance")),
        ("address", Json::from(player.as_str())),
        ("id", Json::Int(3)),
    ])
    .canonical();
    let (head, body) = http(
        w.port,
        &format!(
            "POST /rpc HTTP/1.1\r\nHost: gateway\r\nOrigin: https://app.example\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{ask}",
            ask.len()
        ),
    );
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(head.contains("Access-Control-Allow-Origin: *"));
    assert!(head.contains("Content-Type: application/json"));
    let reply = Json::parse(&body).unwrap();
    assert_eq!(str_of(&reply, "t"), "balance");
    assert_eq!(reply.get("id").and_then(Json::as_int), Some(3));
    assert!(!str_of(&reply, "proof").is_empty());
    let (head, body) = http(w.port, "GET /describe HTTP/1.1\r\nHost: gateway\r\n\r\n");
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(str_of(&Json::parse(&body).unwrap(), "t"), "describe");
    // A stream needs a socket that stays open; a body that is not a request, a body past the
    // limit and a path that is nothing are refused.
    for (request, status) in [
        (
            "POST / HTTP/1.1\r\nContent-Length: 11\r\n\r\n{\"t\":\"sub\"}".to_string(),
            "200",
        ),
        (
            "POST / HTTP/1.1\r\nContent-Length: 3\r\n\r\nabc".to_string(),
            "400",
        ),
        (
            format!(
                "POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
                MAX_MESSAGE + 1
            ),
            "400",
        ),
        ("GET /nothing HTTP/1.1\r\n\r\n".to_string(), "404"),
    ] {
        let (head, body) = http(w.port, &request);
        assert!(head.starts_with(&format!("HTTP/1.1 {status}")), "{head}");
        assert_eq!(
            str_of(&Json::parse(&body).unwrap(), "code"),
            "gateway/bad-request"
        );
    }
}

#[test]
fn health_and_v0_health_return_identical_200_json() {
    let mut w = world();
    let initial_height = w.sim.chain.head.height as i64;
    let (h_head, h_body) = http(w.port, "GET /health HTTP/1.1\r\nHost: gateway\r\n\r\n");
    let (v0_head, v0_body) = http(w.port, "GET /v0/health HTTP/1.1\r\nHost: gateway\r\n\r\n");
    assert!(h_head.starts_with("HTTP/1.1 200"), "{h_head}");
    assert!(v0_head.starts_with("HTTP/1.1 200"), "{v0_head}");
    assert!(h_head.contains("Content-Type: application/json"), "{h_head}");
    assert!(v0_head.contains("Content-Type: application/json"), "{v0_head}");
    assert!(v0_head.contains("Access-Control-Allow-Origin: *"), "{v0_head}");
    assert_eq!(h_body, v0_body, "/health and /v0/health must match byte-for-byte");

    let health = Json::parse(&v0_body).unwrap();
    assert_eq!(str_of(&health, "t"), "health");
    assert_eq!(health.get("ok"), Some(&Json::Bool(true)));
    assert_eq!(
        str_of(&health, "chainId"),
        hex(&w.sim.chain.config.chain_id)
    );
    assert_eq!(
        health.get("height").and_then(Json::as_int),
        Some(initial_height)
    );

    w.step();
    let (h2_head, h2_body) = http(w.port, "GET /health HTTP/1.1\r\nHost: gateway\r\n\r\n");
    let (v02_head, v02_body) = http(w.port, "GET /v0/health HTTP/1.1\r\nHost: gateway\r\n\r\n");
    assert!(h2_head.starts_with("HTTP/1.1 200"), "{h2_head}");
    assert!(v02_head.starts_with("HTTP/1.1 200"), "{v02_head}");
    assert_eq!(h2_body, v02_body);
    assert_eq!(
        Json::parse(&v02_body)
            .unwrap()
            .get("height")
            .and_then(Json::as_int),
        Some(initial_height + 1)
    );
}
