//! The gateway: a line of JSON per message over TCP. It takes transactions, streams each
//! finalized block with its certificate, and answers from the last finalized state. It holds no
//! secret: everything it serves is public chain state.
use crate::{
    app::Msg,
    state::{Event, Params, State},
    types::{hex, num, Block, Digest},
};
use commonware_utils::channel::mpsc::UnboundedSender;
use mine_core::{parse_hex, Json};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::{mpsc, Arc, Mutex},
    thread,
};

pub struct Published {
    pub block: Arc<Block>,
    pub digest: Digest,
    pub certificate: Option<Vec<u8>>,
    pub state: Arc<State>,
    pub events: Arc<Vec<Event>>,
}

pub struct Hub {
    pub info: Json,
    subscribers: Mutex<Vec<mpsc::Sender<Arc<Published>>>>,
    latest: Mutex<Option<Arc<Published>>>,
    submit: Mutex<Option<UnboundedSender<Msg>>>,
}

#[derive(Clone, Default)]
struct Subscription {
    on: bool,
    table: Option<u64>,
    seat: Option<usize>,
    full: bool,
}

impl Hub {
    pub fn new(identity: &[u8], namespace: &[u8], params: &Params) -> Arc<Hub> {
        let info = Json::obj([
            ("t", Json::from("info")),
            ("identity", Json::from(hex(identity))),
            ("namespace", Json::from(hex(namespace))),
            ("seedDelay", num(params.seed_delay)),
            ("viewMs", num(params.view_ms)),
        ]);
        Arc::new(Hub { info, subscribers: Mutex::new(Vec::new()), latest: Mutex::new(None), submit: Mutex::new(None) })
    }

    pub fn connect(&self, submit: UnboundedSender<Msg>) {
        *self.submit.lock().unwrap() = Some(submit);
    }

    pub fn publish(&self, published: Published) {
        let published = Arc::new(published);
        *self.latest.lock().unwrap() = Some(published.clone());
        self.subscribers.lock().unwrap().retain(|s| s.send(published.clone()).is_ok());
    }

    pub fn serve(self: &Arc<Self>, listener: TcpListener) {
        let hub = self.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let hub = hub.clone();
                thread::spawn(move || hub.connection(stream));
            }
        });
    }

    fn connection(self: Arc<Self>, stream: TcpStream) {
        let _ = stream.set_nodelay(true);
        let Ok(read) = stream.try_clone() else { return };
        let out = Arc::new(Mutex::new(stream));
        let subscription = Arc::new(Mutex::new(Subscription::default()));
        let (sender, receiver) = mpsc::channel::<Arc<Published>>();
        self.subscribers.lock().unwrap().push(sender);
        {
            let (out, subscription) = (out.clone(), subscription.clone());
            thread::spawn(move || {
                for published in receiver {
                    let sub = subscription.lock().unwrap().clone();
                    if sub.on && !send(&out, &block_message(&published, &sub)) {
                        break;
                    }
                }
            });
        }
        for line in BufReader::new(read).lines() {
            let Ok(line) = line else { break };
            let Ok(request) = Json::parse(&line) else { continue };
            let reply = match request.get("t").and_then(Json::as_str) {
                Some("info") => Some(self.info.clone()),
                Some("submit") => {
                    let bytes = request.get("tx").and_then(Json::as_str).and_then(parse_hex);
                    if let (Some(bytes), Some(submit)) = (bytes, self.submit.lock().unwrap().as_ref()) {
                        let _ = submit.send(Msg::Tx { bytes, gossip: true });
                    }
                    None
                }
                Some("sub") => {
                    *subscription.lock().unwrap() = Subscription {
                        on: true,
                        table: request.get("table").and_then(Json::as_int).map(|t| t as u64),
                        seat: request.get("seat").and_then(Json::as_int).map(|s| s as usize),
                        full: request.get("full").and_then(Json::as_bool).unwrap_or(false),
                    };
                    None
                }
                Some("account") => self.latest.lock().unwrap().as_ref().and_then(|p| {
                    let address = request.get("address")?.as_str()?;
                    let key: [u8; 32] = parse_hex(address)?.try_into().ok()?;
                    let account = p.state.accounts.get(&key).cloned().unwrap_or_default();
                    Some(Json::obj([
                        ("t", Json::from("account")),
                        ("address", Json::from(address)),
                        ("nonce", num(account.nonce)),
                        ("balance", Json::from(account.balance.to_string())),
                        ("height", num(p.state.height)),
                    ]))
                }),
                Some("proof") => self.latest.lock().unwrap().as_ref().and_then(|p| {
                    let id = request.get("table")?.as_int()? as u64;
                    let table = p.state.tables.get(&id)?;
                    let parts = p.state.root_parts();
                    Some(Json::obj([
                        ("t", Json::from("proof")),
                        ("table", num(id)),
                        ("height", num(p.state.height)),
                        ("head", Json::from(hex(&parts.head))),
                        ("accounts", Json::from(hex(&parts.accounts))),
                        ("leaves", Json::arr(parts.leaves.iter().map(|(id, leaf)| Json::arr([num(*id), Json::from(hex(leaf))])))),
                        ("leaf", Json::from(table.leaf_json().canonical())),
                    ]))
                }),
                Some("log") => self.latest.lock().unwrap().as_ref().and_then(|p| {
                    let id = request.get("table")?.as_int()? as u64;
                    let log = p.state.tables.get(&id)?.heat.as_ref()?.log()?;
                    Some(Json::obj([("t", Json::from("log")), ("table", num(id)), ("log", Json::from(mine_core::encode_log(&log)))]))
                }),
                _ => None,
            };
            if let Some(reply) = reply {
                if !send(&out, &reply) {
                    break;
                }
            }
        }
    }
}

fn send(out: &Mutex<TcpStream>, message: &Json) -> bool {
    let mut line = message.canonical();
    line.push('\n');
    out.lock().unwrap().write_all(line.as_bytes()).is_ok()
}

fn block_message(p: &Published, sub: &Subscription) -> Json {
    let bytes = p.block.encode();
    let mut txs = Vec::new();
    let mut events = Vec::new();
    for event in p.events.iter() {
        match event {
            Event::Tx { id, ok, why } => txs.push(Json::arr([Json::from(hex(id.as_ref())), Json::Bool(*ok), Json::from(why.as_str())])),
            Event::Table { table, what } if sub.table.is_none_or(|t| t == *table) => {
                events.push(Json::arr([num(*table), what.clone()]));
            }
            Event::Table { .. } => {}
        }
    }
    let mut pairs = vec![
        ("t", Json::from("block")),
        ("height", num(p.block.height)),
        ("view", num(p.block.view)),
        ("digest", Json::from(hex(p.digest.as_ref()))),
        ("timestamp", num(p.block.timestamp)),
        ("clock", Json::Int(p.state.clock)),
        ("root", Json::from(hex(&p.block.state_root))),
        ("size", num(bytes.len())),
        ("txs", Json::Arr(txs)),
        ("events", Json::Arr(events)),
    ];
    if let Some(certificate) = &p.certificate {
        pairs.push(("certificate", Json::from(hex(certificate))));
    }
    if sub.full {
        pairs.push(("block", Json::from(hex(&bytes))));
    }
    if let Some(table) = sub.table.and_then(|id| p.state.tables.get(&id)) {
        pairs.push(("table", table.view(sub.seat, p.state.clock)));
    }
    Json::obj(pairs)
}
