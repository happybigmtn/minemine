//! A generator of blocks driven by bytes, shared by the property tests and the fuzz target.
//!
//! Any byte string is a valid script: it is read as a sequence of blocks over a small fixed set of
//! accounts. The generator looks at the state it is extending, so that most items name things that
//! exist (the right nonce, a lobby with buy-ins held, an open table, the next epoch to close) and
//! long sequences reach deep states; a part of every script is deliberately wrong, so refusals
//! are exercised too. Nothing here is part of consensus.

use crate::effect::Effect;
use crate::input::{
    Beacon, BlockInputs, ChainInput, Change, HourCheck, Item, MinerShare, MiningClose,
    MinuteShares, TableInput, Tx, TxBody,
};
use crate::invariants::{check_block, Breach};
use crate::num::{part, Amount};
use crate::params::{Params, ProjectKeys, EMBER, MINE};
use crate::state::{EmberRule, Instructions, State};
use crate::types::{AccountId, Asset, GameId, Lobby, PlaceHolder, TableId};

/// A reader of the script. Past its end every read is zero.
pub struct Script<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Script<'a> {
    /// Starts reading a script.
    pub fn new(data: &'a [u8]) -> Script<'a> {
        Script { data, at: 0 }
    }

    /// Whether the script has been read to its end.
    pub fn done(&self) -> bool {
        self.at >= self.data.len()
    }

    /// The next byte.
    pub fn byte(&mut self) -> u8 {
        let b = self.data.get(self.at).copied().unwrap_or(0);
        self.at += 1;
        b
    }

    /// The next eight bytes as a number.
    pub fn word(&mut self) -> u64 {
        let mut w = 0u64;
        for _ in 0..8 {
            w = w << 8 | self.byte() as u64;
        }
        w
    }

    /// A number below `n`.
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            self.byte() as usize % n
        }
    }
}

/// The account whose key is `n` repeated.
pub fn id(n: u8) -> AccountId {
    AccountId([n; 32])
}

/// How many ordinary accounts the generator plays: keys 1 to this.
pub const USERS: u8 = 8;
/// The keys the generator delegates to.
pub const SESSION_KEYS: [u8; 3] = [50, 51, 52];

/// The project's keys in every generated chain.
pub fn keys() -> ProjectKeys {
    ProjectKeys {
        treasury: id(100),
        faucet_operator: id(101),
        bots: vec![id(110), id(111), id(112)],
        fleet: vec![id(120), id(121)],
    }
}

/// The settled parameters with the periods shortened, so that a script of a few hundred blocks
/// passes through the prologue, the window, the last batch and the end of a lock.
pub fn quick_params() -> Params {
    let mut p = Params::settled(keys(), 1_000_000);
    p.halving_epochs = 24 * 20;
    p.faucet_opens_at = 100 * MINE;
    p.tables_open_at = 50 * MINE;
    p.staking_after_days = 1;
    p.notice_days = 2;
    p.month_days = 2;
    p.invite_from_day = 1;
    p.invite_to_day = 20;
    p.backstop_epoch = 24 * 40;
    p.window_days = 5;
    p.big_bang_min_days = 8;
    p.incentive_days = 30;
    p.general_allowance = 40;
    p.evidence_bounty = 10 * MINE;
    p.fleet_stop_epochs = 12;
    // A person's day of 100 minutes among the script's few miners is thousands of MINE: the floor
    // is raised so that the ladder moves a few times inside one script.
    p.ladder_days = 12;
    p.ladder_floor_buy_ins = 20_000;
    p.newcomer_weeks = 1;
    // A band the pool crosses inside one script: 10,000 and 20,000 MINE at the first block.
    p.pool_floor_bps = 1;
    p.pool_top_bps = 2;
    p.notice_short_days = 1;
    p.notice_long_days = 3;
    p
}

fn amount(g: &mut Script, held: Amount) -> Amount {
    match g.below(8) {
        0 => 1 + g.byte() as Amount,
        1 => MINE,
        2 => held / 2,
        3 => held,
        4 => held.saturating_add(1),
        5 => g.word() as Amount * 1_000_000_000,
        6 => held / 10,
        _ => (1 + g.below(50) as Amount) * MINE,
    }
}

fn user(g: &mut Script) -> AccountId {
    id(1 + g.below(USERS as usize) as u8)
}

fn anyone(g: &mut Script) -> AccountId {
    match g.below(12) {
        0 => id(100),
        1 => id(101),
        2 => id(110 + g.below(3) as u8),
        3 => id(120 + g.below(2) as u8),
        4 => id(SESSION_KEYS[g.below(3)]),
        5 => id(200 + g.below(4) as u8),
        _ => user(g),
    }
}

fn lobby(g: &mut Script, s: &State) -> Lobby {
    Lobby {
        tier: g.below(s.params.tiers.len() + 1) as u8 % 5,
        room: if g.below(4) == 0 {
            1 + g.below(2) as u64
        } else {
            0
        },
    }
}

fn tx(g: &mut Script, s: &State) -> Tx {
    let signer = anyone(g);
    let account = s.accounts.get(&signer);
    let (mine, embers) = account.map_or((0, 0), |a| (a.mine, a.embers));
    let mut nonce = account.map_or(0, |a| a.nonce);
    if g.below(40) == 0 {
        nonce += 1;
    }
    let body = match g.below(22) {
        0 | 1 => TxBody::Transfer {
            to: anyone(g),
            asset: Asset::Mine,
            amount: amount(g, mine),
            tag: g.byte() as u64,
        },
        2 => TxBody::Transfer {
            to: anyone(g),
            asset: Asset::Ember,
            amount: amount(g, embers),
            tag: 0,
        },
        3 => TxBody::Invite {
            to: anyone(g),
            amount: amount(g, mine),
        },
        4 => TxBody::FaucetGrant {
            to: anyone(g),
            daily: g.below(2) == 0,
        },
        5..=8 => TxBody::Enter { lobby: lobby(g, s) },
        9 => TxBody::Leave { lobby: lobby(g, s) },
        10 => TxBody::Delegate {
            key: id(SESSION_KEYS[g.below(3)]),
            budget: amount(g, mine),
            expires_epoch: s.epoch + g.below(60) as u64,
            agent_bps: if g.below(2) == 0 {
                0
            } else {
                g.below(120) as u16 * 100
            },
        },
        11 => TxBody::Revoke {
            key: id(SESSION_KEYS[g.below(3)]),
        },
        12 | 13 => TxBody::Stake {
            amount: amount(g, mine),
            months: if g.below(2) == 0 {
                0
            } else {
                g.below(50) as u8
            },
        },
        14 => TxBody::Unstake {
            amount: amount(g, s.stakes.get(&signer).map_or(0, |x| x.staked)),
        },
        15 => TxBody::ChooseTerm {
            months: g.below(50) as u8,
        },
        16 => TxBody::ExtendLock {
            months: g.below(50) as u8,
        },
        17 | 18 => {
            let sell = if g.below(2) == 0 {
                Asset::Mine
            } else {
                Asset::Ember
            };
            let give = amount(g, if sell == Asset::Mine { mine } else { embers });
            // The least accepted: nothing, a little under the pool's price, or far over it.
            let fair = match sell {
                Asset::Mine => crate::num::checked_mul_div(give, s.pool.embers, s.pool.mine.max(1))
                    .unwrap_or(0),
                Asset::Ember => {
                    crate::num::checked_mul_div(give, s.pool.mine, s.pool.embers.max(1))
                        .unwrap_or(0)
                }
            };
            let min_out = match g.below(4) {
                0 => 0,
                1 => fair / 100 * 98,
                2 => fair,
                _ => fair.saturating_mul(2),
            };
            TxBody::Swap {
                sell,
                amount: give,
                min_out,
            }
        }
        19 => {
            let sell = if g.below(2) == 0 {
                Asset::Mine
            } else {
                Asset::Ember
            };
            let give = amount(g, if sell == Asset::Mine { mine } else { embers });
            let fair = match sell {
                Asset::Mine => crate::num::checked_mul_div(give, s.pool.embers, s.pool.mine.max(1))
                    .unwrap_or(0),
                Asset::Ember => {
                    crate::num::checked_mul_div(give, s.pool.mine, s.pool.embers.max(1))
                        .unwrap_or(0)
                }
            };
            TxBody::SetWaiting {
                sell,
                amount: give,
                min_out: fair / 100 * (90 + g.below(20) as Amount),
                then_stake: g.below(2) == 0,
            }
        }
        20 => TxBody::CancelWaiting,
        _ => {
            let bps = |g: &mut Script| g.below(6) as u16 * 2_500;
            TxBody::Instruct(Instructions {
                mining_stake_bps: bps(g),
                mining_swap_bps: bps(g),
                win_stake_bps: bps(g),
                win_swap_bps: bps(g),
                win_send_bps: bps(g),
                win_send_to: if g.below(3) == 0 {
                    None
                } else {
                    Some(anyone(g))
                },
                embers: match g.below(3) {
                    0 => EmberRule::Hold,
                    1 => EmberRule::Swap,
                    _ => EmberRule::SwapAt,
                },
                embers_level: (500 + g.below(1_000) as Amount) * MINE,
                embers_then_stake: g.below(2) == 0,
                stake_months: g.below(50) as u8,
            })
        }
    };
    Tx {
        signer,
        nonce,
        body,
    }
}

/// A division of a table's pool: mostly one that adds up, sometimes one that does not.
fn split(g: &mut Script, s: &State, pool: Amount, seats: usize) -> Vec<Amount> {
    let p = &s.params;
    let payable = pool
        - part(pool, p.rake_burn_bps)
        - part(pool, p.rake_places_bps)
        - part(pool, p.rake_stakers_bps);
    let weights: Vec<Amount> = (0..seats).map(|_| g.below(4) as Amount).collect();
    let all: Amount = weights.iter().sum::<Amount>().max(1);
    let mut out: Vec<Amount> = weights.iter().map(|w| payable / all * w).collect();
    let paid: Amount = out.iter().sum();
    match g.below(10) {
        // Exactly the pool less the rake.
        0..=5 => out[0] += payable - paid,
        // With the dust rounding may leave.
        6 | 7 => out[0] += (payable - paid).saturating_sub(g.below(2 * seats + 1) as Amount),
        // One unit too many.
        8 => out[0] += payable - paid + 1,
        // Far too little.
        _ => {}
    }
    if g.below(30) == 0 {
        out.pop();
    }
    out
}

fn table_input(g: &mut Script, s: &State) -> TableInput {
    match g.below(8) {
        0..=2 => {
            // Seat a lobby that has buy-ins held.
            let lobbies: Vec<Lobby> = s.holds.keys().map(|(l, _)| *l).collect();
            let lobby = if lobbies.is_empty() {
                lobby(g, s)
            } else {
                lobbies[g.below(lobbies.len())]
            };
            let mut seats: Vec<AccountId> = s
                .holds
                .keys()
                .filter(|(l, _)| *l == lobby)
                .map(|(_, k)| *k)
                .collect();
            seats.truncate(2 + g.below(7));
            if g.below(25) == 0 {
                seats.push(user(g));
            }
            let table = TableId(
                s.next_table + g.below(3) as u64
                    - if g.below(20) == 0 {
                        1.min(s.next_table)
                    } else {
                        0
                    },
            );
            TableInput::Open {
                table,
                game: GameId(g.below(3) as u32),
                lobby,
                seats,
            }
        }
        3..=5 => {
            let tables: Vec<_> = s.tables.iter().collect();
            if tables.is_empty() {
                return TableInput::Settle {
                    table: TableId(g.byte() as u64),
                    split: vec![MINE; 2],
                };
            }
            let (id, table) = tables[g.below(tables.len())];
            let split = split(g, s, table.pool, table.seats.len());
            if g.below(6) == 0 {
                TableInput::Fault {
                    table: *id,
                    standings: if g.below(2) == 0 { None } else { Some(split) },
                }
            } else {
                TableInput::Settle { table: *id, split }
            }
        }
        _ => {
            let holds: Vec<_> = s.holds.keys().collect();
            if holds.is_empty() {
                TableInput::Release {
                    lobby: lobby(g, s),
                    key: user(g),
                }
            } else {
                let (lobby, key) = holds[g.below(holds.len())];
                TableInput::Release {
                    lobby: *lobby,
                    key: *key,
                }
            }
        }
    }
}

fn mining(g: &mut Script, s: &State) -> MiningClose {
    let epoch = match g.below(12) {
        0 => s.mining.next_epoch.saturating_sub(1),
        1 => s.epoch,
        2 => s.mining.next_epoch + g.below(3) as u64,
        _ => s.mining.next_epoch,
    };
    let mut miners: Vec<u8> = (1..=USERS)
        .chain([100, 110, 120, 121])
        .filter(|_| g.below(3) != 0)
        .collect();
    if g.below(30) == 0 {
        miners.reverse();
    }
    let shares = miners
        .into_iter()
        .map(|n| MinerShare {
            account: id(n),
            minutes: match g.below(4) {
                0 => (1 << 60) - 1,
                1 => g.word() & ((1 << 60) - 1),
                2 => 1 << g.below(60),
                _ => g.word() | if g.below(20) == 0 { 1 << 63 } else { 0 },
            },
        })
        .collect();
    MiningClose { epoch, shares }
}

/// Some of the accounts that can mine, in rising order, or now and then out of it.
fn miners(g: &mut Script) -> Vec<AccountId> {
    let mut miners: Vec<AccountId> = (1..=USERS)
        .chain([100, 110, 120, 121])
        .filter(|_| g.below(3) != 0)
        .map(id)
        .collect();
    if g.below(30) == 0 {
        miners.reverse();
    }
    miners
}

fn minute(g: &mut Script, s: &State) -> MinuteShares {
    MinuteShares {
        epoch: match g.below(8) {
            0 => s.epoch + 1,
            1 | 2 => s.epoch.saturating_sub(1),
            3 => s.mining.next_epoch,
            _ => s.epoch,
        },
        minute: g.below(61) as u8,
        accounts: miners(g),
    }
}

fn check(g: &mut Script, s: &State) -> HourCheck {
    HourCheck {
        epoch: match g.below(8) {
            0 => s.epoch,
            1 => s.mining.next_epoch + 1,
            2 => s.epoch.saturating_sub(s.params.credit_after_epochs),
            _ => s.mining.next_epoch,
        },
        passed: miners(g),
    }
}

fn chain(g: &mut Script, s: &State) -> ChainInput {
    match g.below(7) {
        0 => ChainInput::AnnounceBigBang {
            epoch: s.epoch + (s.params.window_days * s.params.day_epochs) + g.below(48) as u64
                - if g.below(4) == 0 { 30 } else { 0 },
        },
        1 | 2 => ChainInput::SetPlace {
            index: g.below(34) as u8,
            holder: match g.below(4) {
                0 => PlaceHolder::Empty,
                1 => PlaceHolder::Project,
                _ => PlaceHolder::Outsider(anyone(g)),
            },
        },
        3 => ChainInput::Evidence {
            reporter: anyone(g),
        },
        4 => {
            let p = &s.params;
            let change = match g.below(6) {
                0 => Change::FirstGrantsADay(g.below(600) as u32),
                1 => Change::DailyLightsADay(g.below(3_000) as u32),
                2 => Change::BotsDailyBudget(g.below(10_000) as Amount * p.tiers[0]),
                3 => {
                    let both = p.rake_places_bps + p.rake_stakers_bps;
                    let places_bps = g.below(both as usize + 2) as u32;
                    Change::RakeSplit {
                        places_bps,
                        stakers_bps: both.saturating_sub(places_bps),
                    }
                }
                4 => Change::CreditKeepPpb(999_000_000 + g.below(1_000_002) as u64),
                _ => Change::BoostExtraBps(g.below(20_000) as u32),
            };
            let days = if g.below(2) == 0 {
                p.notice_short_days
            } else {
                p.notice_long_days
            };
            ChainInput::Notice {
                change,
                epoch: s.epoch + days * p.day_epochs + g.below(3) as u64 - g.below(2) as u64,
            }
        }
        _ => ChainInput::GameReleased {
            game: GameId(g.below(3) as u32),
        },
    }
}

/// The next block of the script, built to extend `s`.
pub fn block(g: &mut Script, s: &State) -> BlockInputs {
    let step = match g.below(16) {
        0 => 0,
        1..=8 => 200,
        9..=11 => 60_000,
        12 | 13 => s.params.epoch_ms,
        14 => s.params.epoch_ms * if g.below(3) == 0 { 25 } else { 6 },
        _ => s.params.gap_ms + 1,
    };
    let time_ms = s.time_ms + step;
    let epoch = s.params.epoch_at(time_ms);
    let beacon = if g.below(3) != 0 && (epoch >= s.bank.traded_epoch || g.below(10) == 0) {
        let mut value = [0u8; 32];
        for b in value.iter_mut() {
            *b = g.byte();
        }
        Some(Beacon {
            epoch: if g.below(20) == 0 { epoch + 1 } else { epoch },
            value,
        })
    } else {
        None
    };
    let mut items = Vec::new();
    for _ in 0..g.below(7) {
        items.push(match g.below(16) {
            0..=8 => Item::Tx(tx(g, s)),
            9..=11 => Item::Table(table_input(g, s)),
            12 => Item::Mining(mining(g, s)),
            13 => Item::Minute(minute(g, s)),
            14 => Item::Check(check(g, s)),
            _ => Item::Chain(chain(g, s)),
        });
    }
    let height = if g.below(60) == 0 {
        s.height
    } else {
        s.height + 1
    };
    let time_ms = if g.below(60) == 0 {
        s.time_ms.saturating_sub(1)
    } else {
        time_ms
    };
    BlockInputs {
        height,
        time_ms,
        beacon,
        items,
    }
}

/// What a script did, for tests that ask whether the generator reaches the rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reached {
    /// Blocks applied.
    pub blocks: u64,
    /// Items refused.
    pub refused: u64,
    /// Mining epochs credited with something.
    pub mined: u64,
    /// Tables paid.
    pub tables_paid: u64,
    /// Tables returned.
    pub tables_returned: u64,
    /// Batches cleared.
    pub batches: u64,
    /// Bank trades.
    pub bank_trades: u64,
    /// Days paid.
    pub days_paid: u64,
    /// Standing instructions carried out.
    pub instructed: u64,
    /// Last batches run.
    pub last_batches: u64,
    /// Minutes whose shares landed.
    pub minutes_landed: u64,
    /// Hours in which a check voided shares.
    pub voided: u64,
    /// Times the ladder moved.
    pub ladder_moves: u64,
    /// Days on which the bot pool paid its excess to players.
    pub pool_paid: u64,
}

/// A script failed an invariant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The height of the block that broke it.
    pub height: u64,
    /// The invariant.
    pub breach: Breach,
    /// The block.
    pub block: BlockInputs,
}

/// Plays a script from genesis, checking every invariant after every block. `watch` sees each
/// block with the states around it and its effects, for properties stated outside the kernel.
pub fn play(
    params: Params,
    data: &[u8],
    most_blocks: usize,
    mut watch: impl FnMut(&State, &BlockInputs, &State, &[Effect]),
) -> Result<(State, Reached), Box<Failure>> {
    let mut state = State::genesis(params).expect("the generator's parameters are valid");
    let mut g = Script::new(data);
    let mut reached = Reached::default();
    while !g.done() && (reached.blocks as usize) < most_blocks {
        let inputs = block(&mut g, &state);
        let mut next = state.clone();
        let effects = crate::apply::step(&mut next, &inputs);
        if let Err(breach) = check_block(&state, &next, &effects) {
            return Err(Box::new(Failure {
                height: inputs.height,
                breach,
                block: inputs,
            }));
        }
        watch(&state, &inputs, &next, &effects);
        for effect in &effects {
            match effect {
                Effect::Refused { .. } | Effect::BlockRefused(_) | Effect::BeaconRefused(_) => {
                    reached.refused += 1
                }
                Effect::Mined { miners, .. } if *miners > 0 => reached.mined += 1,
                Effect::TablePaid { .. } => reached.tables_paid += 1,
                Effect::TableReturned { .. } => reached.tables_returned += 1,
                Effect::BatchCleared { .. } => reached.batches += 1,
                Effect::BankTraded { .. } => reached.bank_trades += 1,
                Effect::DayPaid { .. } => reached.days_paid += 1,
                Effect::Instructed { .. } | Effect::EmbersInstructed { .. } => {
                    reached.instructed += 1
                }
                Effect::LastBatch { .. } => reached.last_batches += 1,
                Effect::MinuteLanded { .. } => reached.minutes_landed += 1,
                Effect::Voided { .. } => reached.voided += 1,
                Effect::LadderMoved { .. } => reached.ladder_moves += 1,
                Effect::PoolPaid { paid, .. } if *paid > 0 => reached.pool_paid += 1,
                _ => {}
            }
        }
        reached.blocks += 1;
        state = next;
    }
    Ok((state, reached))
}

/// One Ember, for tests.
pub const ONE_EMBER: Amount = EMBER;
