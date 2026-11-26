//! A small chain for the table layer's tests: the money kernel, the table layer, a clock and a
//! seed for every view, driven one block at a time the way the node drives them.
#![allow(dead_code)]
use mine_core::{keccak256, Action, Hash};
use mine_kernel::{
    apply_in_place, invariants, AccountId, BlockInputs, Effect, Item, Lobby, MinerShare,
    MiningClose, Params, ProjectKeys, State as Kernel, Tx, TxBody, MINE,
};
use mine_table::{
    chain_root, link_at, Commit, Ctx, Delay, DelayOutput, Event, GameId, HashDelay, PlayCall,
    Refusal, Rules, SeedId, Tables,
};
use std::collections::{BTreeMap, BTreeSet};

pub const HOUR: u64 = 3_600_000;
pub const DELAY: HashDelay = HashDelay { steps: 500 };

pub fn id(n: u32) -> AccountId {
    let mut k = [0u8; 32];
    k[28..].copy_from_slice(&n.to_be_bytes());
    k[0] = 7;
    AccountId(k)
}

pub fn treasury() -> AccountId {
    id(900_000)
}
pub fn faucet_operator() -> AccountId {
    id(900_001)
}
pub fn bot(n: u32) -> AccountId {
    id(910_000 + n)
}
pub fn fleet(n: u32) -> AccountId {
    id(920_000 + n)
}
pub fn user(n: u32) -> AccountId {
    id(n)
}

pub fn secret(key: &AccountId, heat: u64) -> Hash {
    let mut data = key.0.to_vec();
    data.extend_from_slice(&heat.to_be_bytes());
    keccak256(&data)
}

pub fn commit_of(key: &AccountId, heat: u64) -> Commit {
    Commit {
        rounds: chain_root(&secret(key, heat)),
        cards: chain_root(&keccak256(&secret(key, heat))),
    }
}

/// Every tier's rotation set to the open-phase fixture `spin` (`games::testgame::Spin`): the
/// tests of windows, openings, delays and refusals were written on an open betting phase, and no
/// game on the chain has one since the pool games before the redesign went.
pub fn spin(r: &mut Rules) {
    for tier in &mut r.tiers {
        tier.rotation = vec![mine_table::games::testgame::SPIN];
    }
}

pub fn seed_of(view: u64) -> Hash {
    keccak256(&[b"seed".as_slice(), &view.to_be_bytes()].concat())
}

pub enum Send {
    Kernel(AccountId, TxBody),
    Enter(AccountId, Lobby, Commit),
    /// A buy-in that asks for a game.
    EnterGame(AccountId, Lobby, Commit, mine_kernel::GameId),
    Play(AccountId, PlayCall),
    Delay(u64, u32, DelayOutput),
}

pub struct Sim {
    pub kernel: Kernel,
    pub tables: Tables,
    pub seeds: BTreeMap<SeedId, Hash>,
    pub time_ms: u64,
    pub view: u64,
    pub events: Vec<Event>,
    pub effects: Vec<Effect>,
    /// What each sent item came to, in the order sent: a table refusal, a kernel refusal as text, or nothing.
    pub results: Vec<Result<(), String>>,
    pub seq: u64,
    /// From this view on, seeds are different ones: another world the chain could have been in.
    pub salt: Option<(u64, u8)>,
    /// After every block, throw the table layer away and read it back from its own bytes, as a
    /// validator that restarts or syncs does (`snapshot.rs`).
    pub restore: bool,
    /// The stage of every table at the end of every block in which the table layer was read
    /// back, so that a test can say which stages a snapshot was taken in.
    pub restored_in: BTreeSet<String>,
}

pub fn params() -> Params {
    let keys = ProjectKeys {
        treasury: treasury(),
        faucet_operator: faucet_operator(),
        bots: (0..16).map(bot).collect(),
        fleet: (0..10).map(fleet).collect(),
    };
    // Keep `Params::settled`'s 20-min epoch clock (expected by snapshot fixtures like `seats.rs`),
    // while overriding V2 emission/grant caps so 3 mined epochs of the 10-node fleet fund test users.
    let mut p = Params::settled(keys, 1_000_000);
    // Table tests bootstrap up to 24 player balances via three mined epochs under equal-credit.
    p.treasury_equal_credit = true;
    p.all_mine += p.mined_cap;
    p.epoch_pool = 100_000 * MINE;
    p.halving_epochs = 500;
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.tiers = vec![MINE, 10 * MINE, 100 * MINE, 1_000 * MINE];
    p.faucet_opens_at = 100 * MINE;
    p.tables_open_at = 50 * MINE;
    p
}

impl Sim {
    /// A chain where the fleet has mined three hours, so that tables and the faucet are open,
    /// and the treasury has sent each of `users` accounts ordinary MINE.
    ///
    /// Mined MINE arrives bound (GDD 9.1; decision 67): it can be a buy-in at a public table and
    /// cannot be sent. An account holds ordinary MINE when a public table has paid it or when
    /// someone who holds ordinary MINE sends it some. The treasury is credited one for one with
    /// what is mined and keeps half as ordinary MINE, so it is the first account that can send:
    /// each user is funded by a signed transfer from it, through the kernel.
    pub fn new(users: u32, rules: impl FnOnce(&mut Rules)) -> Sim {
        let p = params();
        let mut table_rules = Rules::settled(p.tiers[0]);
        // The tests written before the chain's own house seats drive bot keys themselves; the
        // tests of house seats turn them on.
        table_rules.house_seats = false;
        rules(&mut table_rules);
        let kernel = Kernel::genesis(p).expect("the parameters begin a chain");
        let mut sim = Sim {
            time_ms: kernel.params.genesis_ms,
            kernel,
            tables: Tables::new(table_rules),
            seeds: BTreeMap::new(),
            view: 0,
            events: Vec::new(),
            effects: Vec::new(),
            results: Vec::new(),
            seq: 0,
            salt: None,
            restore: false,
            restored_in: BTreeSet::new(),
        };
        let mut miners: Vec<AccountId> = (0..10).map(fleet).collect();
        miners.sort();
        let all_minutes = if sim.kernel.params.minutes >= 64 {
            u64::MAX
        } else {
            (1u64 << sim.kernel.params.minutes) - 1
        };
        let shares: Vec<MinerShare> = miners
            .iter()
            .map(|a| MinerShare {
                account: *a,
                minutes: all_minutes,
            })
            .collect();
        // An epoch is final `credit_after_epochs` after it. Three epochs of the first era are
        // mined, of which the treasury keeps what its fixed shares leave: its transfers are sent
        // inside its per-epoch allowance, advancing an epoch if more users are funded.
        let epoch_ms = sim.kernel.params.epoch_ms;
        let allowance = sim.kernel.params.general_allowance.max(1);
        sim.time_ms += (sim.kernel.params.credit_after_epochs + 2) * epoch_ms;
        let p = &sim.kernel.params;
        let kept = 3
            * u128::from(p.minutes)
            * p.minute_pool(0)
            * (10_000 - p.treasury_shares.total() as u128)
            / 10_000;
        let each = (kept / users.max(1) as u128 / MINE * MINE).min(2_500 * MINE);
        assert!(each >= 100 * MINE, "the treasury can fund {users} accounts");
        let first_batch = users.min(allowance);
        let mut items = vec![
            Item::Mining(MiningClose {
                epoch: 0,
                shares: shares.clone(),
            }),
            Item::Mining(MiningClose {
                epoch: 1,
                shares: shares.clone(),
            }),
            Item::Mining(MiningClose { epoch: 2, shares }),
        ];
        items.extend((0..first_batch).map(|i| {
            Item::Tx(Tx {
                signer: treasury(),
                nonce: i as u64,
                body: TxBody::Transfer {
                    to: user(i),
                    asset: mine_kernel::Asset::Mine,
                    amount: each,
                    tag: 0,
                },
            })
        }));
        sim.raw_block(items);
        assert!(sim.kernel.opened.tables_day > 0, "tables are open");
        assert!(sim.kernel.opened.faucet, "the faucet is open");
        assert!(
            !sim.effects
                .iter()
                .any(|e| matches!(e, Effect::Refused { .. })),
            "the treasury's transfers were taken: {:?}",
            sim.effects
        );
        let mut funded = first_batch;
        while funded < users {
            let end = (funded + allowance).min(users);
            sim.time_ms += epoch_ms;
            let batch: Vec<Item> = (funded..end)
                .map(|i| {
                    Item::Tx(Tx {
                        signer: treasury(),
                        nonce: i as u64,
                        body: TxBody::Transfer {
                            to: user(i),
                            asset: mine_kernel::Asset::Mine,
                            amount: each,
                            tag: 0,
                        },
                    })
                })
                .collect();
            sim.raw_block(batch);
            assert!(
                !sim.effects
                    .iter()
                    .any(|e| matches!(e, Effect::Refused { .. })),
                "the treasury's transfers were taken: {:?}",
                sim.effects
            );
            funded = end;
        }
        assert!((0..users).all(|i| sim.mine_of(&user(i)) == each));
        sim
    }

    fn raw_block(&mut self, items: Vec<Item>) {
        self.view += 1;
        let inputs = BlockInputs {
            height: self.kernel.height + 1,
            time_ms: self.time_ms,
            beacon: None,
            seed: [0; 32],
            items,
        };
        self.effects = apply_in_place(&mut self.kernel, &inputs);
        self.check();
    }

    /// One block carrying exactly these items, applied as a validator applies them — for the
    /// kernel items (pool calls, admin) no table-layer call produces.
    pub fn items(&mut self, items: Vec<Item>) -> Vec<Effect> {
        self.raw_block(items);
        self.effects.clone()
    }

    pub fn check(&self) {
        invariants::check_state(&self.kernel).expect("the kernel's invariants hold");
        assert!(self.tables.consistent());
    }

    pub fn nonce(&self, who: &AccountId) -> u64 {
        self.kernel.accounts.get(who).map_or(0, |a| a.nonce)
    }

    /// One block `dt` milliseconds after the last, at the next view, carrying `sends`.
    pub fn block(&mut self, dt: u64, sends: Vec<Send>) -> Vec<Event> {
        self.block_at_view(dt, self.view + 1, sends)
    }

    /// One block at a chosen view. The block carries the seeds of every view before its own.
    pub fn block_at_view(&mut self, dt: u64, view: u64, sends: Vec<Send>) -> Vec<Event> {
        assert!(view > self.view);
        for v in 1..view {
            let seed = match self.salt {
                Some((from, salt)) if v >= from => {
                    keccak256(&[seed_of(v).as_slice(), &[salt]].concat())
                }
                _ => seed_of(v),
            };
            self.seeds
                .entry(SeedId { term: 0, view: v })
                .or_insert(seed);
        }
        self.view = view;
        self.time_ms += dt;
        let ctx = Ctx {
            height: self.kernel.height + 1,
            time_ms: self.time_ms,
            next: SeedId {
                term: 0,
                view: view + 1,
            },
            seeds: &self.seeds,
        };
        let mut items = Vec::new();
        let mut out = Vec::new();
        let before: BTreeMap<Vec<u8>, Option<Vec<u8>>> = self
            .tables
            .leaf_keys()
            .into_iter()
            .map(|k| (k.clone(), self.tables.leaf(&k)))
            .collect();
        self.tables.take_dirty();
        self.tables.begin(&self.kernel, &ctx, &mut items, &mut out);
        let mut entered = Vec::new();
        let mut results: Vec<(Option<usize>, Result<(), String>)> = Vec::new();
        let mut nonces: BTreeMap<AccountId, u64> = BTreeMap::new();
        for send in sends {
            match send {
                Send::Kernel(who, body) => {
                    let nonce = *nonces.entry(who).or_insert_with(|| self.nonce(&who));
                    nonces.insert(who, nonce + 1);
                    results.push((Some(items.len()), Ok(())));
                    items.push(Item::Tx(Tx {
                        signer: who,
                        nonce,
                        body,
                    }));
                }
                Send::Enter(..) | Send::EnterGame(..) => {
                    let (who, lobby, commit, game) = match send {
                        Send::Enter(w, l, c) => (w, l, c, None),
                        Send::EnterGame(w, l, c, g) => (w, l, c, Some(g)),
                        _ => unreachable!(),
                    };
                    let nonce = *nonces.entry(who).or_insert_with(|| self.nonce(&who));
                    nonces.insert(who, nonce + 1);
                    entered.push((items.len(), lobby, who, commit, game));
                    results.push((Some(items.len()), Ok(())));
                    items.push(Item::Tx(Tx {
                        signer: who,
                        nonce,
                        body: TxBody::Enter { lobby },
                    }));
                }
                Send::Play(who, call) => {
                    let r = self
                        .tables
                        .play(&who, &call, &self.kernel, &mut items, &mut out);
                    results.push((None, r.map_err(|r| r.code().to_string())));
                }
                Send::Delay(table, round, output) => {
                    let r = self.tables.delay_result(
                        table,
                        round,
                        &output,
                        &DELAY,
                        &self.kernel,
                        &mut items,
                        &mut out,
                    );
                    results.push((None, r.map_err(|r| r.code().to_string())));
                }
            }
        }
        self.tables.end(&ctx, &mut out);
        let inputs = BlockInputs {
            height: ctx.height,
            time_ms: self.time_ms,
            beacon: None,
            seed: [0; 32],
            items,
        };
        self.effects = apply_in_place(&mut self.kernel, &inputs);
        let refused: BTreeMap<usize, String> = self
            .effects
            .iter()
            .filter_map(|e| match e {
                Effect::Refused { item, why } => Some((*item as usize, format!("{why:?}"))),
                _ => None,
            })
            .collect();
        self.tables.after(
            &self.kernel,
            &refused.keys().copied().collect::<BTreeSet<usize>>(),
        );
        for (index, lobby, who, commit, game) in entered {
            if !refused.contains_key(&index) {
                self.tables
                    .entered_game(&self.kernel, lobby, who, commit, game);
            }
        }
        self.results = results
            .into_iter()
            .map(|(index, r)| match index.and_then(|i| refused.get(&i)) {
                Some(why) => Err(why.clone()),
                None => r,
            })
            .collect();
        // Every leaf that changed was marked: the state root can be kept incrementally.
        let dirty = self.tables.take_dirty();
        let mut keys: BTreeSet<Vec<u8>> = before.keys().cloned().collect();
        keys.extend(self.tables.leaf_keys());
        for key in keys {
            let was = before.get(&key).cloned().flatten();
            if was != self.tables.leaf(&key) {
                assert!(
                    dirty.contains(&key),
                    "leaf {key:?} changed and was not marked"
                );
            }
        }
        self.check();
        if self.restore {
            self.read_back();
        }
        self.events.extend(out.iter().cloned());
        out
    }

    /// Replace the table layer with what its bytes decode to. The bytes of that are the same
    /// bytes, and every leaf under the state root is the same leaf.
    fn read_back(&mut self) {
        let bytes = self.tables.encode();
        let back =
            Tables::decode(self.tables.rules.clone(), &bytes).expect("the bytes are a state");
        assert!(
            back.encode() == bytes,
            "the state read back has other bytes"
        );
        assert_eq!(back.leaf_keys(), self.tables.leaf_keys());
        for key in back.leaf_keys() {
            assert!(
                back.leaf(&key) == self.tables.leaf(&key),
                "leaf {key:?} is another leaf after the state is read back"
            );
        }
        for table in back.tables() {
            let stage = table.summary();
            let stage = stage.get("stage").and_then(|s| s.get("t"));
            self.restored_in
                .insert(stage.and_then(|t| t.as_str()).unwrap().to_string());
        }
        self.tables = back;
    }

    /// Blocks every 200 ms with nothing in them, for `ms` of chain time.
    pub fn run(&mut self, ms: u64) -> Vec<Event> {
        let mut all = Vec::new();
        for _ in 0..ms / 200 {
            all.extend(self.block(200, Vec::new()));
        }
        all
    }

    pub fn enter(&self, who: AccountId, tier: u8) -> Send {
        Send::Enter(who, Lobby { tier, room: 0 }, commit_of(&who, 0))
    }

    /// A buy-in at a tier's public lobby that asks for a game.
    pub fn enter_game(&self, who: AccountId, tier: u8, game: mine_kernel::GameId) -> Send {
        Send::EnterGame(who, Lobby { tier, room: 0 }, commit_of(&who, 0), game)
    }

    /// One chip on a spot: a tap at Roulette.
    pub fn bet(&mut self, who: AccountId, table: u64, spot: &str) -> Send {
        self.seq += 1;
        let action = Action::new(spot);
        Send::Play(
            who,
            PlayCall::Act {
                table,
                seq: self.seq,
                action: action.to_json().canonical(),
            },
        )
    }

    pub fn open(&self, who: AccountId, table: u64, round: u32) -> Send {
        Send::Play(
            who,
            PlayCall::Open {
                table,
                round,
                link: link_at(&secret(&who, 0), round).unwrap(),
            },
        )
    }

    pub fn mine_of(&self, who: &AccountId) -> u128 {
        self.kernel.accounts.get(who).map_or(0, |a| a.mine)
    }

    /// The table a key sits at.
    pub fn table_of(&self, who: &AccountId) -> u64 {
        self.tables.table_of(who).expect("the key is seated")
    }

    /// Play the heat at `table` to its end with every seat opening every round, betting as
    /// `bets` says for (round, seat): a spot and a number of chips. Returns every event of the heat.
    pub fn play_out(
        &mut self,
        table: u64,
        mut bets: impl FnMut(u32, usize) -> Option<(&'static str, i64)>,
        mut opens: impl FnMut(u32, usize) -> bool,
    ) -> Vec<Event> {
        let mut all = Vec::new();
        let mut bet_round = None;
        let mut opened_round = None;
        for _ in 0..2_000 {
            let Some(t) = self.tables.table(table) else {
                break;
            };
            let keys: Vec<AccountId> = t.seats.iter().map(|s| s.key).collect();
            let summary = t.summary();
            let round = summary.get("round").and_then(|r| r.as_int()).unwrap() as u32;
            let stage = summary
                .get("stage")
                .and_then(|s| s.get("t"))
                .and_then(|t| t.as_str())
                .unwrap()
                .to_string();
            let mut sends = Vec::new();
            if stage == "play" && bet_round != Some(round) {
                bet_round = Some(round);
                for (seat, key) in keys.iter().enumerate() {
                    if let Some((spot, chips)) = bets(round, seat) {
                        for _ in 0..chips {
                            sends.push(self.bet(*key, table, spot));
                        }
                    }
                }
            }
            if stage == "opening" && opened_round != Some(round) {
                opened_round = Some(round);
                for (seat, key) in keys.iter().enumerate() {
                    if opens(round, seat) {
                        sends.push(self.open(*key, table, round));
                    }
                }
            }
            if stage == "delay" {
                let (_, r, input) = self
                    .tables
                    .delays_wanted()
                    .into_iter()
                    .find(|(t, _, _)| *t == table)
                    .unwrap();
                sends.push(Send::Delay(table, r, DELAY.eval(&input)));
            }
            all.extend(self.block(200, sends));
        }
        assert!(self.tables.table(table).is_none(), "the heat ended");
        all
    }
}

pub fn settled(events: &[Event], table: u64) -> Option<(Vec<i64>, Vec<i64>, Vec<u128>)> {
    events.iter().find_map(|e| match e {
        Event::Settled {
            table: t,
            scores,
            penalties,
            split,
            ..
        } if *t == table => Some((scores.clone(), penalties.clone(), split.clone())),
        _ => None,
    })
}

pub fn seated(events: &[Event]) -> Vec<(u64, Vec<AccountId>)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Seated { table, seats, .. } => Some((*table, seats.clone())),
            _ => None,
        })
        .collect()
}

pub fn _unused(_: GameId, _: Refusal) {}
