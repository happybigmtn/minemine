//! Scripted miners on a running network (`docs/build/MINING-CHAIN.md`, section 6).
//!
//! Many accounts mine through one gateway as devices would: each minute they read the
//! minute's input from the state, do the piece with the mining crate, and send a claim; when
//! an hour's beacon has landed they compute their lot, prove the picked pieces and send the
//! answer. Some of them are scripted to misbehave: an account that claims without doing the
//! work, and one that works and never answers. The report says what the chain did with each,
//! and what the claims cost it: how long a claim took to be final, how far apart blocks were
//! while claims arrived, and how long after a minute's end its shares were in the accounts.
use commonware_cryptography::{ed25519, Signer as _};
use draupnir_mining::{miner::HourWork, minute, piece};
use mine_core::{hex, parse_hex, Hash, Json};
use mine_gateway::agent::{percentile, Conn};
use mine_node::{
    exec::account_key,
    kcodec,
    local::Local,
    mining::{hour_key, opened_key, Clock, Hour, Opened},
    types::{key_of, Call, Key, Tx},
};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// What the miners are started with.
pub struct Args {
    /// Accounts that mine honestly, taken from the genesis's players from `first_player` on:
    /// they have passed a check before, so their shares land as each minute closes.
    pub accounts: usize,
    /// The first player used.
    pub first_player: usize,
    /// New accounts that mine honestly: keys the chain has never seen.
    pub newcomers: usize,
    /// Accounts, after the honest ones, that claim every minute and do no work.
    pub cheats: usize,
    /// Accounts, after those, that work and claim and never answer their lot.
    pub silent: usize,
    /// How many of the network's hours to mine, from the first whole one.
    pub hours: u64,
    /// Threads that do the pieces and the proofs.
    pub threads: usize,
    /// The validator whose gateway is used.
    pub gateway: usize,
    /// When in a minute a claim is sent: this long after the minute opened at the earliest.
    pub send_from_ms: u64,
    /// And at the latest. A device finishes its piece near the minute's end.
    pub send_to_ms: u64,
    /// Answers sent in a second. A validator keeps an uncounted transaction for a hundred
    /// blocks, so answers are sent no faster than blocks take them.
    pub answers_a_second: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Honest,
    Newcomer,
    Cheat,
    Silent,
}

struct Account {
    key: ed25519::PrivateKey,
    id: Key,
    role: Role,
}

/// A transaction this process sent and waits to see in a block.
enum Sent {
    Claim {
        account: usize,
        minute: u64,
        at_ms: u64,
    },
    Answer,
}

/// What the threads share.
#[derive(Default)]
struct Shared {
    sent: BTreeMap<String, Sent>,
    /// The results an account holds, by account and hour.
    work: BTreeMap<(usize, u64), HourWork>,
    claims_sent: u64,
    answers_sent: u64,
    gateway_refused: BTreeMap<String, u64>,
}

/// Asks the gateway for a leaf of the state.
fn read(ask: &mut Conn, key: &[u8]) -> Option<Vec<u8>> {
    ask.send(Json::obj([
        ("t", Json::from("read")),
        ("key", Json::from(hex(key))),
    ]));
    let reply = ask.until("read")?;
    parse_hex(reply.get("leaf")?.as_str()?)
}

fn submit(out: &Mutex<TcpStream>, tx: &Tx) {
    let mut line = Json::obj([
        ("t", Json::from("submit")),
        ("tx", Json::from(hex(&tx.encode()))),
    ])
    .canonical();
    line.push('\n');
    let _ = out.lock().unwrap().write_all(line.as_bytes());
}

fn stats(mut values: Vec<u64>) -> Json {
    values.sort_unstable();
    let num = |v: u64| Json::Int(v as i64);
    Json::obj([
        ("count", num(values.len() as u64)),
        ("p50", num(percentile(&values, 50))),
        ("p95", num(percentile(&values, 95))),
        ("p99", num(percentile(&values, 99))),
        ("max", num(percentile(&values, 100))),
    ])
}

fn amount(v: u128) -> Json {
    Json::from(v.to_string())
}

/// Runs the miners and returns the report.
pub fn run(local: &Local, args: Args) -> Json {
    let chain = local.chain();
    let (chain_id, rules) = (chain.config.chain_id, chain.config.node);
    let clock = Clock::of(&chain.kernel.params);
    let addr = [local.gateway_addr(args.gateway)];
    let mut accounts = Vec::new();
    let roles = [
        (args.accounts, Role::Honest),
        (args.cheats, Role::Cheat),
        (args.silent, Role::Silent),
    ];
    let mut player = args.first_player;
    for (count, role) in roles {
        for _ in 0..count {
            let key = local.player_key(player);
            player += 1;
            accounts.push(Account {
                id: key_of(&key.public_key()),
                key,
                role,
            });
        }
    }
    for i in 0..args.newcomers {
        let key = ed25519::PrivateKey::from_seed(5_000_000 + i as u64);
        accounts.push(Account {
            id: key_of(&key.public_key()),
            key,
            role: Role::Newcomer,
        });
    }
    let accounts = Arc::new(accounts);
    // One of each role is watched: its account is read around each minute's end and at the
    // end of the run.
    let watched: Vec<usize> = [Role::Honest, Role::Newcomer, Role::Cheat, Role::Silent]
        .iter()
        .filter_map(|role| accounts.iter().position(|a| a.role == *role))
        .collect();

    let mut watch = Conn::open(&addr, 0);
    watch.send(Json::obj([("t", Json::from("sub"))]));
    let mut ask = Conn::open(&addr, 0);
    let stream = TcpStream::connect(addr[0]).expect("the gateway answers");
    let _ = stream.set_nodelay(true);
    let shared = Arc::new(Mutex::new(Shared::default()));
    // The gateway answers every submit with a line; they are read so that it never waits.
    {
        let (replies, shared) = (stream.try_clone().expect("a socket clones"), shared.clone());
        thread::spawn(move || {
            for line in BufReader::new(replies).lines().map_while(Result::ok) {
                let Ok(json) = Json::parse(&line) else {
                    continue;
                };
                if json.get("t").and_then(Json::as_str) == Some("refused") {
                    let code = json.get("code").and_then(Json::as_str).unwrap_or("?");
                    *shared
                        .lock()
                        .unwrap()
                        .gateway_refused
                        .entry(code.to_string())
                        .or_default() += 1;
                }
            }
        });
    }
    let out = Arc::new(Mutex::new(stream));

    let account_of = |ask: &mut Conn, index: usize| -> Json {
        let leaf = read(ask, &account_key(&accounts[index].id));
        match leaf.as_deref().and_then(kcodec::read_account) {
            None => Json::Null,
            Some(a) => Json::obj([
                ("provisional", amount(a.fresh)),
                ("mined", amount(a.mined)),
                ("checked", amount(a.checked)),
                ("debt", amount(a.debt)),
            ]),
        }
    };

    // Per block: its time, how many transactions, its size.
    let mut blocks: Vec<(u64, u64, u64)> = Vec::new();
    let mut claim_ms: Vec<u64> = Vec::new();
    let mut refused: BTreeMap<String, u64> = BTreeMap::new();
    let (mut claims_in, mut answers_in) = (0u64, 0u64);
    // The minutes each account's claims were taken for, by hour, as bits.
    let mut marks: BTreeMap<(u64, usize), u64> = BTreeMap::new();
    let mut opened: BTreeMap<u64, Opened> = BTreeMap::new();
    let mut landings: Vec<Json> = Vec::new();
    let mut beacons: Vec<Json> = Vec::new();
    let mut hours: Vec<Json> = Vec::new();
    let mut samples: Vec<Json> = Vec::new();
    // The minute whose landing is being watched: its number and the watched honest
    // account's provisional MINE before it.
    let mut landing: Option<(u64, String)> = None;
    let (mut first_hour, mut last_minute) = (None::<u64>, None::<u64>);
    let mut answered: BTreeMap<u64, bool> = BTreeMap::new();

    while let Some(message) = watch.until("block") {
        let int = |name: &str| message.get(name).and_then(Json::as_int).unwrap_or(0) as u64;
        let (time, height) = (int("timestamp"), int("height"));
        let txs = message.get("txs").and_then(Json::as_arr).unwrap_or(&[]);
        blocks.push((time, txs.len() as u64, int("size")));
        {
            let mut s = shared.lock().unwrap();
            for tx in txs {
                let Some([id, ok, why]) = tx.as_arr().and_then(|t| <&[Json; 3]>::try_from(t).ok())
                else {
                    continue;
                };
                let Some(sent) = s.sent.remove(id.as_str().unwrap_or("")) else {
                    continue;
                };
                if ok.as_bool() != Some(true) {
                    *refused
                        .entry(why.as_str().unwrap_or("?").to_string())
                        .or_default() += 1;
                    continue;
                }
                match sent {
                    Sent::Claim {
                        account,
                        minute,
                        at_ms,
                    } => {
                        claims_in += 1;
                        claim_ms.push(time.saturating_sub(at_ms));
                        *marks.entry((clock.hour_of(minute), account)).or_default() |=
                            1 << clock.in_hour(minute);
                    }
                    Sent::Answer => answers_in += 1,
                }
            }
        }
        let minute = clock.minute_at(time);
        let hour = clock.hour_of(minute);
        // The first whole hour after the miners started is the first mined.
        let first = *first_hour.get_or_insert(hour + 1);
        let last_hour = first + args.hours - 1;

        // A share's landing: the watched honest account is read in each block from the
        // minute's end until its provisional MINE has changed.
        if let Some((m, before)) = &landing {
            let now = account_of(&mut ask, watched[0]).canonical();
            if now != *before {
                landings.push(Json::obj([
                    ("minute", Json::Int(*m as i64)),
                    (
                        "msAfterTheMinutesEnd",
                        Json::Int(time as i64 - clock.end_of(*m) as i64),
                    ),
                    ("height", Json::Int(height as i64)),
                ]));
                landing = None;
            } else if time > clock.end_of(*m) + 60_000 {
                landing = None;
            }
        }

        // A new minute: read its input, do the pieces, send the claims.
        if last_minute != Some(minute) && (first..=last_hour).contains(&hour) {
            if let Some(previous) = last_minute.filter(|p| clock.hour_of(*p) >= first) {
                landing = Some((previous, account_of(&mut ask, watched[0]).canonical()));
            }
            if let Some(o) = read(&mut ask, &opened_key(minute)).and_then(|l| Opened::decode(&l)) {
                opened.insert(minute, o);
                let (accounts, shared, out) = (accounts.clone(), shared.clone(), out.clone());
                let (threads, squarings) = (args.threads.max(1), rules.piece_squarings);
                let (from, to) = (args.send_from_ms, args.send_to_ms.max(args.send_from_ms));
                let began = Instant::now();
                let in_hour = clock.in_hour(minute);
                thread::spawn(move || {
                    // The pieces, on every thread; then each claim at its own moment of the
                    // minute, as devices of different speeds would send them.
                    let jobs: Vec<usize> = (0..accounts.len()).collect();
                    let results: Vec<(usize, Hash)> = thread::scope(|scope| {
                        let handles: Vec<_> = jobs
                            .chunks(jobs.len().div_ceil(threads).max(1))
                            .map(|chunk| {
                                let (accounts, shared) = (&accounts, &shared);
                                scope.spawn(move || {
                                    let mut done = Vec::new();
                                    for &i in chunk {
                                        let a = &accounts[i];
                                        if a.role == Role::Cheat {
                                            done.push((i, [i as u8; 32]));
                                            continue;
                                        }
                                        let input = piece::input(
                                            &chain_id, &o.seed, &o.beacon, minute, &a.id,
                                        );
                                        let result = piece::work(&input, squarings);
                                        shared
                                            .lock()
                                            .unwrap()
                                            .work
                                            .entry((i, hour))
                                            .or_insert_with(|| HourWork::new(hour))
                                            .record(in_hour, result);
                                        done.push((i, minute::commitment(&result)));
                                    }
                                    done
                                })
                            })
                            .collect();
                        handles
                            .into_iter()
                            .flat_map(|h| h.join().unwrap_or_default())
                            .collect()
                    });
                    let n = results.len().max(1) as u64;
                    for (k, (i, commitment)) in results.into_iter().enumerate() {
                        let due = Duration::from_millis(from + (to - from) * k as u64 / n);
                        if let Some(wait) = due.checked_sub(began.elapsed()) {
                            thread::sleep(wait);
                        }
                        let call = Call::Claim { minute, commitment };
                        let tx = Tx::sign(&chain_id, &accounts[i].key, 0, call);
                        {
                            let mut s = shared.lock().unwrap();
                            s.claims_sent += 1;
                            s.sent.insert(
                                hex(tx.id().as_ref()),
                                Sent::Claim {
                                    account: i,
                                    minute,
                                    at_ms: now_ms(),
                                },
                            );
                        }
                        submit(&out, &tx);
                    }
                });
            }
        }
        last_minute = Some(minute);

        // An hour whose beacon has landed: every account that works answers its lot.
        for h in first..=last_hour.min(hour.saturating_sub(1)) {
            // Asked for every fifth block: a connection's reads are bounded by the rules.
            if answered.contains_key(&h) || height % 5 != 0 {
                continue;
            }
            let Some(state) = read(&mut ask, &hour_key(h)).and_then(|l| Hour::decode(&l)) else {
                continue;
            };
            let Some(beacon) = state.beacon else {
                continue;
            };
            answered.insert(h, true);
            beacons.push(Json::obj([
                ("hour", Json::Int(h as i64)),
                (
                    "msAfterTheHoursEnd",
                    Json::Int(
                        beacon.at_ms as i64
                            - clock.end_of(h * clock.minutes + clock.minutes - 1) as i64,
                    ),
                ),
            ]));
            let lots: Vec<(usize, Vec<u8>)> = accounts
                .iter()
                .enumerate()
                .filter(|(_, a)| matches!(a.role, Role::Honest | Role::Newcomer))
                .filter_map(|(i, a)| {
                    let marks = *marks.get(&(h, i))?;
                    let lot = minute::lot(&beacon.value, &a.id, h, marks, rules.checks as u8);
                    Some((i, lot))
                })
                .collect();
            let (accounts, shared, out) = (accounts.clone(), shared.clone(), out.clone());
            let (threads, squarings) = (args.threads.max(1), rules.piece_squarings);
            let (opened, minutes) = (opened.clone(), clock.minutes);
            let gap = Duration::from_micros(1_000_000 / args.answers_a_second.max(1));
            thread::spawn(move || {
                thread::scope(|scope| {
                    for chunk in lots.chunks(lots.len().div_ceil(threads).max(1)) {
                        let (accounts, shared, out, opened) = (&accounts, &shared, &out, &opened);
                        scope.spawn(move || {
                            for (i, lot) in chunk {
                                let a = &accounts[*i];
                                let work = shared.lock().unwrap().work.get(&(*i, h)).cloned();
                                let proven = work.and_then(|w| {
                                    w.prove_lot(lot, |m| {
                                        let minute = h * minutes + m as u64;
                                        let o = opened[&minute];
                                        let input = piece::input(
                                            &chain_id, &o.seed, &o.beacon, minute, &a.id,
                                        );
                                        piece::work_with_proof(&input, squarings, 1 << 20)
                                    })
                                });
                                let Some(proven) = proven else {
                                    continue;
                                };
                                let call = Call::Answer {
                                    hour: h,
                                    account: a.id,
                                    proven,
                                };
                                let tx = Tx::sign(&chain_id, &a.key, 0, call);
                                {
                                    let mut s = shared.lock().unwrap();
                                    s.answers_sent += 1;
                                    s.sent.insert(hex(tx.id().as_ref()), Sent::Answer);
                                }
                                submit(out, &tx);
                                // Each thread takes its part of the rate.
                                thread::sleep(gap * threads as u32);
                            }
                        });
                    }
                });
            });
        }

        // The watched accounts, once an hour and when the last mined hour is final.
        let done = hour > last_hour + clock.credit_after;
        if done || (hour > first && samples.len() < (hour - first) as usize) {
            samples.push(Json::obj([
                ("hour", Json::Int(hour as i64)),
                ("height", Json::Int(height as i64)),
                (
                    "accounts",
                    Json::Arr(
                        watched
                            .iter()
                            .map(|&i| {
                                let role = match accounts[i].role {
                                    Role::Honest => "honest",
                                    Role::Newcomer => "newcomer",
                                    Role::Cheat => "claims without work",
                                    Role::Silent => "never answers",
                                };
                                Json::obj([
                                    ("role", Json::from(role)),
                                    ("account", account_of(&mut ask, i)),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ]));
        }
        if done {
            for h in first..=last_hour {
                hours.push(Json::obj([
                    ("hour", Json::Int(h as i64)),
                    (
                        "accountsWithAClaim",
                        Json::Int(marks.keys().filter(|(hh, _)| *hh == h).count() as i64),
                    ),
                ]));
            }
            break;
        }
    }

    // Blocks in the mined hours: how far apart, and how full.
    let gaps = |with_txs: bool| -> Vec<u64> {
        blocks
            .windows(2)
            .filter(|w| !with_txs || w[1].1 > 0)
            .map(|w| w[1].0.saturating_sub(w[0].0))
            .collect()
    };
    let s = shared.lock().unwrap();
    let map = |m: &BTreeMap<String, u64>| {
        Json::obj(m.iter().map(|(k, v)| (k.clone(), Json::Int(*v as i64))))
    };
    Json::obj([
        ("accounts", Json::Int(accounts.len() as i64)),
        ("pieceSquarings", Json::Int(rules.piece_squarings as i64)),
        ("claimGraceMs", Json::Int(rules.claim_grace_ms as i64)),
        ("claimsSent", Json::Int(s.claims_sent as i64)),
        ("claimsTaken", Json::Int(claims_in as i64)),
        ("answersSent", Json::Int(s.answers_sent as i64)),
        ("answersTaken", Json::Int(answers_in as i64)),
        ("refusedInBlocks", map(&refused)),
        ("refusedByTheGateway", map(&s.gateway_refused)),
        ("claimSentToItsBlocksTimeMs", stats(claim_ms)),
        ("blockGapMs", stats(gaps(false))),
        ("blockGapMsOfBlocksWithTransactions", stats(gaps(true))),
        (
            "transactionsInABlock",
            stats(blocks.iter().map(|b| b.1).collect()),
        ),
        ("blockBytes", stats(blocks.iter().map(|b| b.2).collect())),
        ("shareLandings", Json::Arr(landings)),
        ("beacons", Json::Arr(beacons)),
        ("hours", Json::Arr(hours)),
        ("watched", Json::Arr(samples)),
    ])
}
