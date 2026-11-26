//! The gateway for a browser: the hub's own messages over WebSocket, and over plain HTTP for a
//! page that wants one answer and no stream.
//!
//! A browser cannot open the hub's TCP lines, so this is a second front on the same [`Hub`]:
//! every request goes through [`Hub::answer`] and every block through [`block_message`], so the
//! two fronts cannot say different things, and the quotas are the same rules.
//!
//! - **WebSocket** (`GET` with `Upgrade: websocket`): one JSON message per text frame, both ways.
//!   A request may carry an `id`; its answer then carries the same `id`, and a request the hub
//!   has no answer for is answered `refused` with `gateway/bad-request`, so that a page can pair
//!   every answer with its question. `sub` is answered `subscribed`. Block messages carry no id.
//! - **HTTP**: `GET /health` and `GET /v0/health` return the gateway's JSON health summary;
//!   `GET /describe` is the chain's description; `POST` with one JSON request as the
//!   body is that request's answer; `OPTIONS` is the preflight. Every answer allows any origin:
//!   everything served is public chain state, and nothing here reads a cookie.
//!
//! Every value is JSON a browser reads without loss: bytes are hex, amounts are decimal strings,
//! and the integers (heights, times, counts) are below 2^53.
//!
//! No TLS here: a public gateway sits behind a proxy that terminates it (`docs/build/CLIENT.md`).
//! [`WebLimits`] is what such a gateway takes from the open internet (`docs/build/PHONE.md`).
use crate::hub::{block_message, Allowance, Hub, Quotas, Subscription};
use mine_core::Json;
use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

/// The most bytes of one request's head.
const MAX_HEAD: usize = 8 * 1024;
/// The most bytes of one message from a client, including hex-encoded admin payloads.
pub const MAX_MESSAGE: usize = 100 * 1024;
/// How long a client has to send its request's head, all of it: one deadline, not a timeout
/// that each byte starts again.
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
/// One address may hold at most one tenth of a bounded gateway's connections.
const ADDRESS_SHARE_DIVISOR: usize = 10;

const CORS: &str = "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: content-type\r\nAccess-Control-Max-Age: 86400\r\n";

/// What a gateway on a public address takes from the internet. The default takes everything, as
/// a gateway on loopback for one machine's tests does. Every request on a connection is still
/// under the hub's own quotas: reads per connection and submissions per account, from the rules.
#[derive(Clone, Debug, Default)]
pub struct WebLimits {
    /// The most connections open at once; 0 is no limit. A positive limit also gives each
    /// address at most one tenth of the places, rounded up to one place.
    pub connections: usize,
    /// The most connections open at once from one address; 0 is no limit.
    pub per_address: usize,
    /// The most connections one address may open in ten seconds; 0 is no limit.
    pub opens_per_ten_seconds: u32,
    /// Proxies whose `X-Forwarded-For` names the client: the last entry of all its lines taken
    /// together, which is the one the proxy added. From any other peer the header is ignored
    /// and the connection is counted against the peer's address as soon as it is accepted;
    /// only a connection from a proxy waits for its head to be counted.
    pub forwarded_by: Vec<IpAddr>,
    /// Trusted client addresses exempt from the per-address, share and opening limits and from
    /// the HTTP per-address read quota. The total connection bound still applies to them, and
    /// their heads, bodies and frames stay bounded. From a trusted proxy this is the forwarded
    /// client's address, never the proxy's own.
    pub allow_ips: Vec<IpAddr>,
}

impl WebLimits {
    /// The limits a gateway gets when it binds a public address and its operator has not chosen
    /// narrower ones: bounded in all, bounded by address, and bounded against opening storms.
    pub fn production() -> WebLimits {
        WebLimits {
            connections: 512,
            per_address: 32,
            opens_per_ten_seconds: 60,
            forwarded_by: Vec::new(),
            allow_ips: Vec::new(),
        }
    }
}

/// One address's connections and windows. `opens` counts new connections; `reads` persists
/// across the one-request HTTP connections so closing a connection cannot launder a read burst.
struct Address {
    open: usize,
    opens: Allowance,
    reads: Allowance,
}

impl Address {
    fn new(now: Instant) -> Address {
        Address {
            open: 0,
            opens: Allowance::new(now),
            reads: Allowance::new(now),
        }
    }
}

/// The connections open now, in all and by address.
#[derive(Default)]
struct Open {
    all: usize,
    by_address: HashMap<IpAddr, Address>,
}

pub(crate) struct Doors {
    limits: WebLimits,
    open: Mutex<Open>,
}

/// Whether a connection is still waiting for its client address, is counted against one, or is
/// trusted and so has no per-address count to return when it ends.
#[derive(Clone, Copy)]
enum DoorState {
    Pending,
    Counted(IpAddr),
    Trusted,
}

/// One connection's place in [`Open`], given back when the connection ends.
pub(crate) struct Ticket {
    doors: Arc<Doors>,
    state: DoorState,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut open = self.doors.open.lock().unwrap();
        open.all = open.all.saturating_sub(1);
        if let DoorState::Counted(address) = self.state {
            if let Some(entry) = open.by_address.get_mut(&address) {
                entry.open = entry.open.saturating_sub(1);
            }
        }
    }
}

impl Doors {
    pub(crate) fn new(limits: WebLimits) -> Arc<Doors> {
        Arc::new(Doors {
            limits,
            open: Mutex::new(Open::default()),
        })
    }

    /// A place for a connection just accepted from `peer`, unless as many are open as the limit
    /// allows. A peer that is not a trusted proxy is the client: it is counted against its own
    /// address here, before it has sent a byte, and turned away if that address is at its limit.
    /// An allowlisted direct peer is bounded only by the total number of connections.
    pub(crate) fn enter(self: &Arc<Self>, peer: IpAddr, now: Instant) -> Option<Ticket> {
        let proxied = self.limits.forwarded_by.contains(&peer);
        let mut open = self.open.lock().unwrap();
        if self.limits.connections > 0 && open.all >= self.limits.connections {
            return None;
        }
        let state = if proxied {
            DoorState::Pending
        } else if self.limits.allow_ips.contains(&peer) {
            DoorState::Trusted
        } else {
            if !self.count(&mut open, peer, now) {
                return None;
            }
            DoorState::Counted(peer)
        };
        open.all += 1;
        Some(Ticket {
            doors: self.clone(),
            state,
        })
    }

    /// Drop address entries with no connections when the map grows past its bound. Their
    /// allowances may then restart, the trade for keeping memory bounded under an address spray.
    fn prune(open: &mut Open) {
        if open.by_address.len() > 10_000 {
            open.by_address.retain(|_, entry| entry.open > 0);
        }
    }

    /// Take one of `address`'s places and one of its opens, if it has both left.
    fn count(&self, open: &mut Open, address: IpAddr, now: Instant) -> bool {
        Self::prune(open);
        let entry = open
            .by_address
            .entry(address)
            .or_insert_with(|| Address::new(now));
        let share_cap = (self.limits.connections / ADDRESS_SHARE_DIVISOR).max(1);
        if (self.limits.connections > 0 && entry.open >= share_cap)
            || (self.limits.per_address > 0 && entry.open >= self.limits.per_address)
            || (self.limits.opens_per_ten_seconds > 0
                && !entry.opens.take(self.limits.opens_per_ten_seconds, now))
        {
            return false;
        }
        entry.open += 1;
        true
    }

    /// Count a connection that came through a proxy against the client's address the proxy
    /// forwarded: false if that address has as many open as it may, or has opened as many as
    /// it may in this window. A connection already counted or trusted at [`Doors::enter`] passes.
    fn admit(&self, ticket: &mut Ticket, address: IpAddr, now: Instant) -> bool {
        match ticket.state {
            DoorState::Counted(_) | DoorState::Trusted => return true,
            DoorState::Pending => {}
        }
        if self.limits.allow_ips.contains(&address) {
            ticket.state = DoorState::Trusted;
            return true;
        }
        let mut open = self.open.lock().unwrap();
        if !self.count(&mut open, address, now) {
            return false;
        }
        ticket.state = DoorState::Counted(address);
        true
    }

    /// Take one HTTP read from `address`'s persistent window. An allowlisted address has no
    /// per-address read window; every other address is limited even though each HTTP answer
    /// closes its connection.
    fn take_read(&self, address: IpAddr, limit: u32, now: Instant) -> bool {
        if self.limits.allow_ips.contains(&address) {
            return true;
        }
        let mut open = self.open.lock().unwrap();
        Self::prune(&mut open);
        open.by_address
            .entry(address)
            .or_insert_with(|| Address::new(now))
            .reads
            .take(limit, now)
    }

    /// The client's address: the peer's, or, from a trusted proxy, the last entry of every
    /// `X-Forwarded-For` line taken in order. A proxy appends the address it saw; whatever a
    /// client wrote itself comes before it.
    fn client(&self, peer: IpAddr, head: &Head) -> IpAddr {
        if !self.limits.forwarded_by.contains(&peer) {
            return peer;
        }
        let forwarded: Vec<&str> = head
            .headers
            .iter()
            .filter(|(name, _)| name == "x-forwarded-for")
            .map(|(_, value)| value.as_str())
            .collect();
        forwarded
            .join(",")
            .rsplit(',')
            .next()
            .and_then(|a| a.trim().parse().ok())
            .unwrap_or(peer)
    }
}

/// A connection's reads under one deadline while `until` is set: every read is given only the
/// time left, so a client that sends a byte at a time cannot stretch it.
struct Timed {
    stream: TcpStream,
    until: Option<Instant>,
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(until) = self.until {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            self.stream.set_read_timeout(Some(left))?;
        }
        self.stream.read(buf)
    }
}

/// SHA-1, which the WebSocket handshake is defined with (RFC 6455, section 4.2.2). It guards
/// nothing here: it only shows the server read the client's key.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in message.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes(word.try_into().expect("four bytes"));
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        for (slot, value) in h.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Base64 with padding, for the handshake's answer.
pub fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// What a server answers a client's `Sec-WebSocket-Key` with.
pub fn accept_key(key: &str) -> String {
    let mut data = key.trim().as_bytes().to_vec();
    data.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64(&sha1(&data))
}

/// One frame from the server: unmasked, final, of the given opcode.
pub fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0x80 | opcode];
    match payload.len() {
        n if n < 126 => out.push(n as u8),
        n if n <= 0xFFFF => {
            out.push(126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(payload);
    out
}

/// What a client sent.
#[derive(Debug, PartialEq, Eq)]
enum Incoming {
    /// A whole text message, its fragments joined.
    Text(Vec<u8>),
    /// A ping, to answer with its payload.
    Ping(Vec<u8>),
    /// Something to pass over: a pong.
    Nothing,
    /// The client closed, or broke the protocol: the connection ends.
    Close,
}

/// Read one frame, joining fragments into `partial`. A client's frames must be masked, a control
/// frame must be whole and short, and no message may pass [`MAX_MESSAGE`].
fn read_frame(reader: &mut impl Read, partial: &mut Option<Vec<u8>>) -> Incoming {
    let mut head = [0u8; 2];
    if reader.read_exact(&mut head).is_err() {
        return Incoming::Close;
    }
    let (fin, opcode) = (head[0] & 0x80 != 0, head[0] & 0x0F);
    let masked = head[1] & 0x80 != 0;
    if head[0] & 0x70 != 0 || !masked {
        return Incoming::Close;
    }
    let mut len = u64::from(head[1] & 0x7F);
    if len == 126 {
        let mut ext = [0u8; 2];
        if reader.read_exact(&mut ext).is_err() {
            return Incoming::Close;
        }
        len = u64::from(u16::from_be_bytes(ext));
    } else if len == 127 {
        let mut ext = [0u8; 8];
        if reader.read_exact(&mut ext).is_err() {
            return Incoming::Close;
        }
        len = u64::from_be_bytes(ext);
    }
    let control = opcode >= 8;
    let carried = partial.as_ref().map_or(0, Vec::len) as u64;
    if len.saturating_add(carried) > MAX_MESSAGE as u64 || (control && (len > 125 || !fin)) {
        return Incoming::Close;
    }
    let mut mask = [0u8; 4];
    let mut payload = vec![0u8; len as usize];
    if reader.read_exact(&mut mask).is_err() || reader.read_exact(&mut payload).is_err() {
        return Incoming::Close;
    }
    for (i, byte) in payload.iter_mut().enumerate() {
        *byte ^= mask[i % 4];
    }
    match opcode {
        // Text, or binary holding the same JSON.
        1 | 2 if partial.is_none() => {
            if fin {
                Incoming::Text(payload)
            } else {
                *partial = Some(payload);
                Incoming::Nothing
            }
        }
        0 => {
            let Some(mut whole) = partial.take() else {
                return Incoming::Close;
            };
            whole.extend_from_slice(&payload);
            if fin {
                Incoming::Text(whole)
            } else {
                *partial = Some(whole);
                Incoming::Nothing
            }
        }
        9 => Incoming::Ping(payload),
        10 => Incoming::Nothing,
        _ => Incoming::Close,
    }
}

/// The whole size of the frame at the front of `buf`, when `buf` already holds its header:
/// `None` while the header is still arriving, `usize::MAX` for a frame `read_frame` would
/// close on. Lets frames the socket already delivered be queued without blocking on a partial
/// one.
fn frame_len(buf: &[u8]) -> Option<usize> {
    let (&b0, rest) = buf.split_first()?;
    if b0 & 0x70 != 0 {
        return Some(usize::MAX);
    }
    let (&b1, rest) = rest.split_first()?;
    if b1 & 0x80 == 0 {
        return Some(usize::MAX);
    }
    let mut len = u64::from(b1 & 0x7F);
    let mut head = 2usize;
    if len == 126 {
        if rest.len() < 2 {
            return None;
        }
        len = u64::from(u16::from_be_bytes([rest[0], rest[1]]));
        head += 2;
    } else if len == 127 {
        if rest.len() < 8 {
            return None;
        }
        len = u64::from_be_bytes(rest[..8].try_into().ok()?);
        head += 8;
    }
    if len > MAX_MESSAGE as u64 {
        return Some(usize::MAX);
    }
    Some(head + 4 + len as usize)
}

/// A request's head: its first line and its headers, names in lower case.
struct Head {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

fn read_head(reader: &mut BufReader<Timed>) -> Option<Head> {
    let mut used = 0;
    let mut line = String::new();
    let mut next = |line: &mut String| -> Option<()> {
        line.clear();
        let n = reader
            .by_ref()
            .take((MAX_HEAD - used) as u64 + 1)
            .read_line(line)
            .ok()?;
        used += n;
        (n > 0 && used <= MAX_HEAD && line.ends_with('\n')).then_some(())
    };
    next(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next()?.to_string(), parts.next()?.to_string());
    let mut headers = Vec::new();
    loop {
        next(&mut line)?;
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        let (name, value) = trimmed.split_once(':')?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    Some(Head {
        method,
        path,
        headers,
    })
}

fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 {status}\r\n{CORS}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
}

fn refused(code: &str) -> Json {
    Json::obj([("t", Json::from("refused")), ("code", Json::from(code))])
}

/// Put a request's `id` on its answer.
fn with_id(mut reply: Json, id: Option<&Json>) -> Json {
    if let (Json::Obj(map), Some(id)) = (&mut reply, id) {
        map.insert("id".into(), id.clone());
    }
    reply
}

fn send(out: &Mutex<TcpStream>, bytes: &[u8]) -> bool {
    out.lock().unwrap().write_all(bytes).is_ok()
}

/// Map REST read paths under `/v1/art/...` onto the hub's JSON request dialect so a node
/// gateway and `chain-api.prrp.fun` share the exact same URL contract for on-chain ART scripts.
fn parse_art_rest_path(raw_path: &str) -> Option<Json> {
    let (path_only, query) = match raw_path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_path, None),
    };
    let trimmed = path_only.strip_prefix("/v1/art/")?.trim_end_matches('/');
    let segs: Vec<&str> = trimmed.split('/').collect();
    match segs.as_slice() {
        ["releases", id] => {
            let release_id = id.parse::<u32>().ok()?;
            Some(Json::obj([
                ("t", Json::from("artRelease")),
                ("releaseId", Json::Int(i64::from(release_id))),
            ]))
        }
        ["releases", id, "script"] => {
            let release_id = id.parse::<u32>().ok()?;
            Some(Json::obj([
                ("t", Json::from("artReleaseScript")),
                ("releaseId", Json::Int(i64::from(release_id))),
            ]))
        }
        ["releases", id, "listings"] => {
            let release_id = id.parse::<u32>().ok()?;
            Some(Json::obj([
                ("t", Json::from("artListings")),
                ("releaseId", Json::Int(i64::from(release_id))),
            ]))
        }
        ["releases", id, "tokens"] => {
            let release_id = id.parse::<u32>().ok()?;
            let owner = query.and_then(|q| {
                q.split('&')
                    .filter_map(|pair| pair.split_once('='))
                    .find(|(k, _)| *k == "owner")
                    .map(|(_, v)| v)
            });
            let mut fields = vec![
                ("t", Json::from("artTokens")),
                ("releaseId", Json::Int(i64::from(release_id))),
            ];
            if let Some(o) = owner.filter(|s| !s.is_empty()) {
                fields.push(("owner", Json::from(o)));
            }
            Some(Json::obj(fields))
        }
        ["releases", id, "tokens", serial] => {
            let release_id = id.parse::<u32>().ok()?;
            let serial = serial.parse::<u32>().ok()?;
            Some(Json::obj([
                ("t", Json::from("artToken")),
                ("releaseId", Json::Int(i64::from(release_id))),
                ("serial", Json::Int(i64::from(serial))),
            ]))
        }
        ["dependencies", id] => {
            let dep_id = id.parse::<u32>().ok()?;
            Some(Json::obj([
                ("t", Json::from("artDependency")),
                ("depId", Json::Int(i64::from(dep_id))),
            ]))
        }
        _ => None,
    }
}

impl Hub {
    /// Serve browsers on `listener`: WebSocket and plain HTTP, each connection on threads of its
    /// own, as [`Hub::serve`] does for TCP lines.
    pub fn serve_web(self: &Arc<Self>, listener: TcpListener) {
        self.serve_web_with(listener, WebLimits::default());
    }

    /// [`Hub::serve_web`] under `limits`. A connection past a limit is answered `429` with
    /// `gateway/busy` and closed.
    pub fn serve_web_with(self: &Arc<Self>, listener: TcpListener, limits: WebLimits) {
        let hub = self.clone();
        let doors = Doors::new(limits);
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let Some(ticket) = stream
                    .peer_addr()
                    .ok()
                    .and_then(|peer| doors.enter(peer.ip(), Instant::now()))
                else {
                    let _ = stream.set_write_timeout(Some(HEAD_TIMEOUT));
                    respond(
                        &mut stream,
                        "429 Too Many Requests",
                        &refused("gateway/busy").canonical(),
                    );
                    continue;
                };
                let hub = hub.clone();
                let _ = thread::Builder::new()
                    .stack_size(256 * 1024)
                    .spawn(move || hub.web_connection(stream, ticket));
            }
        });
    }

    fn web_connection(self: Arc<Self>, mut stream: TcpStream, mut ticket: Ticket) {
        let _ = stream.set_nodelay(true);
        let Ok(read) = stream.try_clone() else { return };
        let mut reader = BufReader::new(Timed {
            stream: read,
            until: Some(Instant::now() + HEAD_TIMEOUT),
        });
        let Some(head) = read_head(&mut reader) else {
            return respond(
                &mut stream,
                "400 Bad Request",
                &refused("gateway/bad-request").canonical(),
            );
        };
        let Ok(peer) = stream.peer_addr() else { return };
        let doors = ticket.doors.clone();
        let client = doors.client(peer.ip(), &head);
        if !doors.admit(&mut ticket, client, Instant::now()) {
            return respond(
                &mut stream,
                "429 Too Many Requests",
                &refused("gateway/busy").canonical(),
            );
        }
        // HTTP is one request on a connection that closes, so the hub's per-connection window
        // cannot bound reads here. Count every non-submission answer against the client address's
        // persistent window instead; a missing `t` is not counted because the hub returns before
        // its own quota check, and submissions already have their own windows.
        let read_limit = self.read_limit();
        let read_doors = doors.clone();
        let countered = self.clone();
        let read_allowed = move |request: &Json, now: Instant| {
            if request.get("t").and_then(Json::as_str).is_none()
                || crate::hub::is_submission(request)
            {
                return true;
            }
            let admitted = read_doors.take_read(client, read_limit, now);
            if !admitted {
                countered.counters.throttled.fetch_add(1, Ordering::Relaxed);
            }
            admitted
        };
        let upgrade = head
            .header("upgrade")
            .is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
        match (head.method.as_str(), upgrade) {
            ("GET", true) => {
                let Some(key) = head.header("sec-websocket-key") else {
                    return respond(
                        &mut stream,
                        "400 Bad Request",
                        &refused("gateway/bad-request").canonical(),
                    );
                };
                let accepted = stream
                    .write_all(
                        format!(
                            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                            accept_key(key)
                        )
                        .as_bytes(),
                    )
                    .is_ok();
                if accepted {
                    reader.get_mut().until = None;
                    let _ = stream.set_read_timeout(None);
                    self.web_socket(stream, reader);
                }
            }
            ("OPTIONS", _) => {
                let _ = stream.write_all(
                    format!("HTTP/1.1 204 No Content\r\n{CORS}Content-Length: 0\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                );
            }
            ("GET", false)
                if matches!(
                    head.path.split('?').next().unwrap_or(&head.path),
                    "/health" | "/v0/health"
                ) =>
            {
                let now = Instant::now();
                let ask = Json::obj([("t", Json::from("health"))]);
                if !read_allowed(&ask, now) {
                    return respond(
                        &mut stream,
                        "429 Too Many Requests",
                        &refused("gateway/quota").canonical(),
                    );
                }
                respond(&mut stream, "200 OK", &self.health().canonical());
            }
            ("GET", false) if head.path == "/describe" || head.path == "/" => {
                let now = Instant::now();
                let ask = Json::obj([("t", Json::from("describe"))]);
                if !read_allowed(&ask, now) {
                    return respond(
                        &mut stream,
                        "429 Too Many Requests",
                        &refused("gateway/quota").canonical(),
                    );
                }
                let body = self
                    .answer(
                        &ask,
                        &Mutex::new(Subscription::default()),
                        &mut Quotas::new(now),
                        now,
                    )
                    .unwrap_or_else(|| refused("gateway/bad-request"));
                respond(&mut stream, "200 OK", &body.canonical());
            }
            ("GET", false) if head.path.starts_with("/v1/art/") => {
                let ask = parse_art_rest_path(&head.path);
                let Some(ask) = ask else {
                    return respond(
                        &mut stream,
                        "404 Not Found",
                        &refused("gateway/not-found").canonical(),
                    );
                };
                let now = Instant::now();
                if !read_allowed(&ask, now) {
                    return respond(
                        &mut stream,
                        "429 Too Many Requests",
                        &refused("gateway/quota").canonical(),
                    );
                }
                let body = self
                    .answer(
                        &ask,
                        &Mutex::new(Subscription::default()),
                        &mut Quotas::new(now),
                        now,
                    )
                    .unwrap_or_else(|| refused("gateway/bad-request"));
                let status = if body.get("t").and_then(Json::as_str) == Some("refused") {
                    "404 Not Found"
                } else {
                    "200 OK"
                };
                respond(&mut stream, status, &body.canonical());
            }
            ("POST", _) => {
                let len = head
                    .header("content-length")
                    .and_then(|l| l.parse::<usize>().ok())
                    .unwrap_or(0);
                let mut body = vec![0u8; len.min(MAX_MESSAGE + 1)];
                let request = (len <= MAX_MESSAGE && reader.read_exact(&mut body).is_ok())
                    .then(|| String::from_utf8(body).ok())
                    .flatten()
                    .and_then(|text| Json::parse(&text).ok());
                let Some(request) = request else {
                    return respond(
                        &mut stream,
                        "400 Bad Request",
                        &refused("gateway/bad-request").canonical(),
                    );
                };
                // One request, one answer: a stream needs a socket that stays open.
                let now = Instant::now();
                if !read_allowed(&request, now) {
                    let reply = with_id(refused("gateway/quota"), request.get("id"));
                    return respond(&mut stream, "429 Too Many Requests", &reply.canonical());
                }
                let reply = self
                    .answer(
                        &request,
                        &Mutex::new(Subscription::default()),
                        &mut Quotas::new(now),
                        now,
                    )
                    .unwrap_or_else(|| refused("gateway/bad-request"));
                respond(
                    &mut stream,
                    "200 OK",
                    &with_id(reply, request.get("id")).canonical(),
                );
            }
            _ => respond(
                &mut stream,
                "404 Not Found",
                &refused("gateway/bad-request").canonical(),
            ),
        }
    }

    fn web_socket(self: Arc<Self>, stream: TcpStream, mut reader: BufReader<Timed>) {
        let out = Arc::new(Mutex::new(stream));
        let subscription = Arc::new(Mutex::new(Subscription::default()));
        let receiver = self.subscribe();
        let alive = Arc::new(AtomicBool::new(true));
        {
            let (out, subscription, hub, alive) = (
                out.clone(),
                subscription.clone(),
                self.clone(),
                alive.clone(),
            );
            let _ = thread::Builder::new()
                .stack_size(256 * 1024)
                .spawn(move || loop {
                    if !alive.load(Ordering::Relaxed) {
                        break;
                    }
                    let published = match receiver.recv_timeout(Duration::from_secs(1)) {
                        Ok(published) => published,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    let sub = subscription.lock().unwrap().clone();
                    if !sub.on {
                        continue;
                    }
                    let text = block_message(&published, &sub).canonical();
                    hub.counters.streamed.fetch_add(1, Ordering::Relaxed);
                    hub.counters
                        .streamed_bytes
                        .fetch_add(text.len() as u64, Ordering::Relaxed);
                    if !send(&out, &frame(1, text.as_bytes())) {
                        break;
                    }
                });
        }
        let mut quotas = Quotas::new(Instant::now());
        let mut partial = None;
        // Requests the socket already delivered wait here so a submit is answered before the
        // reads queued ahead of it: a burst of reads can never put a tap behind it.
        let mut pending: VecDeque<(Option<Json>, Json)> = VecDeque::new();
        'outer: loop {
            // A blocking read can fill BufReader with several frames. Drain the complete ones
            // before choosing an ask, even when an earlier frame is already pending.
            loop {
                let ready = {
                    let buf = reader.buffer();
                    frame_len(buf).filter(|&total| buf.len() >= total)
                };
                if ready.is_none() {
                    break;
                }
                match read_frame(&mut reader, &mut partial) {
                    Incoming::Text(text) => {
                        let request = String::from_utf8(text)
                            .ok()
                            .and_then(|text| Json::parse(&text).ok());
                        match request {
                            Some(request) => {
                                pending.push_back((request.get("id").cloned(), request));
                            }
                            None => {
                                if !send(
                                    &out,
                                    &frame(
                                        1,
                                        refused("gateway/bad-request").canonical().as_bytes(),
                                    ),
                                ) {
                                    break 'outer;
                                }
                            }
                        }
                    }
                    Incoming::Ping(payload) => {
                        if !send(&out, &frame(10, &payload)) {
                            break 'outer;
                        }
                    }
                    Incoming::Nothing => {}
                    Incoming::Close => break 'outer,
                }
            }
            let index = pending
                .iter()
                .position(|(_, r)| crate::hub::is_submission(r))
                .or_else(|| (!pending.is_empty()).then_some(0));
            let Some(index) = index else {
                // No complete frame was buffered, so wait for the next one.
                match read_frame(&mut reader, &mut partial) {
                    Incoming::Text(text) => {
                        let request = String::from_utf8(text)
                            .ok()
                            .and_then(|text| Json::parse(&text).ok());
                        match request {
                            Some(request) => {
                                pending.push_back((request.get("id").cloned(), request));
                            }
                            None => {
                                if !send(
                                    &out,
                                    &frame(
                                        1,
                                        refused("gateway/bad-request").canonical().as_bytes(),
                                    ),
                                ) {
                                    break;
                                }
                            }
                        }
                    }
                    Incoming::Ping(payload) => {
                        if !send(&out, &frame(10, &payload)) {
                            break;
                        }
                        continue;
                    }
                    Incoming::Nothing => continue,
                    Incoming::Close => break,
                }
                continue;
            };
            let Some((id, request)) = pending.remove(index) else {
                continue;
            };
            let subscribing = request.get("t").and_then(Json::as_str) == Some("sub");
            let reply = match self.answer(&request, &subscription, &mut quotas, Instant::now()) {
                Some(reply) => reply,
                None if subscribing => Json::obj([("t", Json::from("subscribed"))]),
                None => refused("gateway/bad-request"),
            };
            if !send(
                &out,
                &frame(1, with_id(reply, id.as_ref()).canonical().as_bytes()),
            ) {
                break;
            }
        }
        // The closing frame; the stream's thread is also told directly, so even a connection
        // that never subscribed cannot leave a receiver thread parked after the socket is gone.
        alive.store(false, Ordering::Relaxed);
        let _ = send(&out, &frame(8, &[]));
        let _ = out.lock().unwrap().shutdown(std::net::Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn hex20(bytes: [u8; 20]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha1_gives_the_standards_own_answers() {
        // FIPS 180-1, appendix A and B, and the empty message.
        assert_eq!(
            hex20(sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex20(sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        assert_eq!(hex20(sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex20(sha1(&[b'a'; 1000])),
            "291e9a6c66994949b57ba5e650361e98fc36b1ba"
        );
    }

    #[test]
    fn base64_pads_as_the_standard_says() {
        // RFC 4648, section 10.
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
    }

    #[test]
    fn the_handshake_answers_the_standards_example() {
        // RFC 6455, section 1.3.
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    fn masked(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mask = [7u8, 11, 13, 17];
        let mut out = vec![if fin { 0x80 } else { 0 } | opcode];
        match payload.len() {
            n if n < 126 => out.push(0x80 | n as u8),
            n if n <= 0xFFFF => {
                out.push(0x80 | 126);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                out.push(0x80 | 127);
                out.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        out.extend_from_slice(&mask);
        out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        out
    }

    #[test]
    fn a_clients_frames_are_unmasked_joined_and_bounded() {
        let mut partial = None;
        let read = |bytes: Vec<u8>, partial: &mut Option<Vec<u8>>| {
            read_frame(&mut bytes.as_slice(), partial)
        };
        assert_eq!(
            read(masked(true, 1, b"{\"t\":\"describe\"}"), &mut partial),
            Incoming::Text(b"{\"t\":\"describe\"}".to_vec())
        );
        // A long one, with the 16-bit length.
        let long = vec![b'x'; 300];
        assert_eq!(
            read(masked(true, 1, &long), &mut partial),
            Incoming::Text(long)
        );
        // Three fragments make one message.
        assert_eq!(
            read(masked(false, 1, b"{\"t\":"), &mut partial),
            Incoming::Nothing
        );
        assert_eq!(
            read(masked(false, 0, b"\"sub\""), &mut partial),
            Incoming::Nothing
        );
        assert_eq!(
            read(masked(true, 0, b"}"), &mut partial),
            Incoming::Text(b"{\"t\":\"sub\"}".to_vec())
        );
        assert_eq!(
            read(masked(true, 9, b"hi"), &mut partial),
            Incoming::Ping(b"hi".to_vec())
        );
        assert_eq!(read(masked(true, 8, b""), &mut partial), Incoming::Close);
        // A continuation of nothing, a frame that is not masked, a reserved bit, a message past
        // the limit, a length that claims more than was sent: each ends the connection.
        assert_eq!(read(masked(true, 0, b"x"), &mut partial), Incoming::Close);
        assert_eq!(read(frame(1, b"x"), &mut partial), Incoming::Close);
        let mut reserved = masked(true, 1, b"x");
        reserved[0] |= 0x40;
        assert_eq!(read(reserved, &mut partial), Incoming::Close);
        assert_eq!(
            read(masked(true, 1, &vec![0; MAX_MESSAGE + 1]), &mut partial),
            Incoming::Close
        );
        let mut huge = vec![0x81, 0x80 | 127];
        huge.extend_from_slice(&u64::MAX.to_be_bytes());
        assert_eq!(read(huge, &mut partial), Incoming::Close);
        let mut short = masked(true, 1, b"hello");
        short.truncate(short.len() - 2);
        assert_eq!(read(short, &mut partial), Incoming::Close);
        // Fragments together may not pass the limit either.
        let mut partial = Some(vec![0; MAX_MESSAGE]);
        assert_eq!(read(masked(true, 0, b"x"), &mut partial), Incoming::Close);
    }

    #[test]
    fn a_public_gateway_counts_connections_by_the_address_its_proxy_forwards() {
        let proxy: IpAddr = "198.51.100.4".parse().unwrap();
        let doors = Doors::new(WebLimits {
            connections: 30,
            per_address: 2,
            opens_per_ten_seconds: 3,
            forwarded_by: vec![proxy],
            allow_ips: Vec::new(),
        });
        let head = |xff: Option<&str>| Head {
            method: "GET".into(),
            path: "/".into(),
            headers: xff
                .map(|v| vec![("x-forwarded-for".to_string(), v.to_string())])
                .unwrap_or_default(),
        };
        let phone: IpAddr = "203.0.113.7".parse().unwrap();
        // Through the proxy the forwarded address counts; from anyone else the header is ignored.
        assert_eq!(
            doors.client(proxy, &head(Some("1.2.3.4, 203.0.113.7"))),
            phone
        );
        assert_eq!(doors.client(proxy, &head(None)), proxy);
        assert_eq!(doors.client(phone, &head(Some("9.9.9.9"))), phone);
        // Through the proxy each connection is counted once its head names the client.
        let now = Instant::now();
        let mut first = doors.enter(proxy, now).unwrap();
        let mut second = doors.enter(proxy, now).unwrap();
        let mut third = doors.enter(proxy, now).unwrap();
        let rest: Vec<_> = (0..27).map(|_| doors.enter(proxy, now).unwrap()).collect();
        assert!(doors.enter(proxy, now).is_none(), "thirty in all");
        drop(rest);
        assert!(doors.admit(&mut first, phone, now));
        assert!(doors.admit(&mut second, phone, now));
        assert!(!doors.admit(&mut third, phone, now), "two from one address");
        drop(second);
        // A place is given back when a connection ends, but the opens in the window are not.
        let mut fourth = doors.enter(proxy, now).unwrap();
        assert!(doors.admit(&mut fourth, phone, now));
        drop(fourth);
        let mut fifth = doors.enter(proxy, now).unwrap();
        assert!(
            !doors.admit(&mut fifth, phone, now),
            "three opens in ten seconds"
        );
        let other: IpAddr = "198.51.100.1".parse().unwrap();
        assert!(doors.admit(&mut fifth, other, now));
        drop((first, third, fifth));
        assert_eq!(doors.open.lock().unwrap().all, 0);
        // A client that is its own peer is counted when it is accepted, before its head.
        let direct: IpAddr = "192.0.2.50".parse().unwrap();
        let held = doors.enter(direct, now).unwrap();
        assert!(matches!(held.state, DoorState::Counted(address) if address == direct));
        let also = doors.enter(direct, now).unwrap();
        assert!(
            doors.enter(direct, now).is_none(),
            "two from one address, with no head yet"
        );
        drop((held, also));
        // Every forwarded line counts, in order: the proxy's is the last.
        let two_lines = Head {
            method: "GET".into(),
            path: "/".into(),
            headers: vec![
                ("x-forwarded-for".into(), "6.6.6.6".into()),
                ("x-forwarded-for".into(), "203.0.113.7".into()),
            ],
        };
        assert_eq!(doors.client(proxy, &two_lines), phone);
    }

    proptest! {
        /// Any bytes at all as a stream of frames: the parser answers, pings or closes, and
        /// never panics (HANDOFF.md section 7, item 29).
        #[test]
        fn read_frame_never_panics_on_any_bytes(
            bytes in proptest::collection::vec(any::<u8>(), 0..4096),
        ) {
            let mut rest = bytes.as_slice();
            let mut partial = None;
            for _ in 0..16 {
                if rest.is_empty()
                    || matches!(read_frame(&mut rest, &mut partial), Incoming::Close)
                {
                    break;
                }
            }
        }

        /// Well-formed masked frames of every opcode and boundary, strung together:
        /// fragments, pings, pongs, closes and reserved opcodes.
        #[test]
        fn framed_messages_never_panic(
            frames in proptest::collection::vec(
                (any::<bool>(), 0u8..16, proptest::collection::vec(any::<u8>(), 0..700)),
                0..8,
            ),
        ) {
            let mut bytes = Vec::new();
            for (fin, opcode, payload) in &frames {
                bytes.extend_from_slice(&masked(*fin, *opcode, payload));
            }
            let mut rest = bytes.as_slice();
            let mut partial = None;
            for _ in 0..32 {
                if rest.is_empty()
                    || matches!(read_frame(&mut rest, &mut partial), Incoming::Close)
                {
                    break;
                }
            }
        }
    }

    /// A frame whose 64-bit length, added to the bytes an unfinished message already holds,
    /// overflows: refused as a close, not a panic (found fuzzing `read_frame`, item 29).
    #[test]
    fn a_length_that_overflows_with_the_bytes_held_is_refused() {
        let mut partial = Some(vec![0u8]);
        // fin, text, masked, the 64-bit length form; then u64::MAX and the mask.
        let mut frame = vec![0x81, 0xFF];
        frame.extend_from_slice(&u64::MAX.to_be_bytes());
        frame.extend_from_slice(&[0, 0, 0, 0]);
        assert_eq!(
            read_frame(&mut frame.as_slice(), &mut partial),
            Incoming::Close
        );
    }

    #[test]
    fn a_servers_frame_carries_its_length_in_the_three_forms() {
        assert_eq!(frame(1, b"hi"), vec![0x81, 2, b'h', b'i']);
        assert_eq!(frame(1, &[0; 200])[..4], [0x81, 126, 0, 200]);
        let big = frame(1, &vec![0; 70_000]);
        assert_eq!(big[..2], [0x81, 127]);
        assert_eq!(u64::from_be_bytes(big[2..10].try_into().unwrap()), 70_000);
    }
}
