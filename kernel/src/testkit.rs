//! A generator of blocks driven by bytes, shared by the property tests and the fuzz target.
//!
//! Any byte string is a valid script: it is read as a sequence of blocks over a small fixed set of
//! accounts. The generator looks at the state it is extending, so that most items name things that
//! exist (the right nonce, a lobby with buy-ins held, an open table, the next epoch to close) and
//! long sequences reach deep states; a part of every script is deliberately wrong, so refusals
//! are exercised too. Nothing here is part of consensus.

use crate::effect::Effect;
use crate::input::{
    Authority, Beacon, BlockInputs, ChainInput, Change, FirstCheck, HourCheck, Item, KeyGrant,
    MinerShare, MiningClose, MinuteShares, TableInput, Tx, TxBody,
};
use crate::invariants::{check_block, Breach};
use crate::num::{part, Amount};
use crate::params::{Params, ProjectKeys, EMBER, MINE};
use crate::state::{EmberRule, Instructions, State};
use crate::types::{AccountId, Asset, GameId, Lobby, Owner, PlaceHolder, Side, TableId};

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

/// The keys the generator authorises as session keys of the ordinary accounts: one more than
/// an account may have, so that a full ring is reached.
pub const SIGNING_KEYS: [u8; 5] = [60, 61, 62, 63, 64];

/// The daily limit the generator always gives a session key, so that a property can be stated
/// on it whatever the script re-authorises.
pub fn limit_of(key: AccountId) -> Amount {
    match key.0[0] {
        60 => 5 * MINE,
        61 => 40 * MINE,
        62 => 400 * MINE,
        63 => 0,
        _ => 2_000 * MINE,
    }
}

/// The daily tip allowance the generator always gives a session key.
pub fn tips_of(key: AccountId) -> Amount {
    match key.0[0] {
        60 => MINE,
        61 => 3 * MINE,
        62 => 0,
        63 => 50 * MINE,
        _ => 10 * MINE,
    }
}

/// The plain keys the generator adds as owners beside an account's own: a phrase's key, an
/// exported one.
pub const OWNER_KEYS: [u8; 3] = [70, 71, 72];
/// The passkeys the generator adds as owners, by the byte their public key repeats.
pub const PASSKEYS: [u8; 3] = [80, 81, 82];

/// The ordinary accounts from this one up are named by a passkey: no plain key signs for one
/// unless it is added.
pub const FIRST_PASSKEY_USER: u8 = 8;

/// The passkey whose public key repeats `n`. The account it names by itself is `id(n)`: no hash
/// is taken here, because the node works that account out and the kernel takes its word.
pub fn passkey(n: u8) -> Owner {
    let mut key = [n; 33];
    key[0] = 2;
    Owner::Passkey(key)
}

/// The account an owner names by itself, as the node would say it.
pub fn home_of(owner: &Owner) -> AccountId {
    match owner {
        Owner::Key(key) => AccountId(*key),
        Owner::Passkey(key) => id(key[1]),
    }
}

/// The owner an account is named by: its own key, or for the last of the ordinary accounts a
/// passkey.
pub fn named(account: AccountId) -> Owner {
    let n = account.0[0];
    if (FIRST_PASSKEY_USER..=USERS).contains(&n) {
        passkey(n)
    } else {
        Owner::Key(account.0)
    }
}

/// An owner the generator may name: the one the account is named by, or one of the few added
/// owners.
fn an_owner(g: &mut Script, account: AccountId) -> Owner {
    match g.below(8) {
        0..=3 => named(account),
        4 | 5 => Owner::Key([OWNER_KEYS[g.below(3)]; 32]),
        _ => passkey(PASSKEYS[g.below(3)]),
    }
}

/// The terms the generator gives a session key, at once or after the wait: always the key's
/// own limit and tips, so that a property can be stated on them.
fn grant(g: &mut Script, s: &State, signer: AccountId, from: u64) -> KeyGrant {
    let key = id(SIGNING_KEYS[g.below(5)]);
    KeyGrant {
        // Now and then the account itself, which is refused.
        key: if g.below(30) == 0 { signer } else { key },
        // Mostly every scope; sometimes a part, none, or one that does not exist.
        scope: match g.below(6) {
            0 => g.byte() & 31,
            _ => crate::keys::EVERY_SCOPE,
        },
        limit: limit_of(key),
        tips: tips_of(key),
        expires: match g.below(8) {
            0 => from,
            1 => from + s.params.key_life_blocks + 2,
            2 => from + 2 + g.below(s.params.prompt_life_blocks as usize) as u64,
            _ => from + 2 + g.below(s.params.key_life_blocks as usize) as u64,
        },
    }
}

/// What only an owner may ask: a session key at once or after the wait, a revocation, an owner
/// added or removed, the waiting change cancelled.
fn owner_body(g: &mut Script, s: &State, signer: AccountId) -> TxBody {
    match g.below(8) {
        0 | 1 => TxBody::Authorise {
            by: Authority::AccountKey,
            grant: grant(g, s, signer, s.height),
        },
        2 => TxBody::RevokeKey {
            by: Authority::AccountKey,
            key: id(SIGNING_KEYS[g.below(5)]),
        },
        3 | 4 => TxBody::AddOwner {
            owner: an_owner(g, signer),
        },
        // Mostly an added owner: an account whose named owner is gone plays less of the rest.
        5 => TxBody::RemoveOwner {
            owner: if g.below(6) == 0 {
                named(signer)
            } else if g.below(2) == 0 {
                Owner::Key([OWNER_KEYS[g.below(3)]; 32])
            } else {
                passkey(PASSKEYS[g.below(3)])
            },
        },
        6 => TxBody::CancelOwnerChange,
        _ => TxBody::AuthoriseLater {
            grant: grant(g, s, signer, s.height + s.params.owner_wait_blocks),
        },
    }
}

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
    p.halving_epochs = p.day_epochs * 20;
    // Exercise both partial and full crowds in the 8-user fuzzer, with open tables & uncapped daily mining so scripts reach session-key limits.
    p.full_crowd = 4;
    p.epoch_pool = 15_000 * MINE;
    p.mining_daily_cap = 0;
    p.faucet_opens_at = 100 * MINE;
    p.tables_open_at = 50 * MINE;
    p.staking_after_days = 1;
    p.notice_days = 2;
    p.month_days = 2;
    p.invite_from_day = 1;
    p.invite_to_day = 20;
    p.backstop_epoch = p.day_epochs * 40;
    p.window_days = 5;
    p.big_bang_min_days = 8;
    p.incentive_days = 30;
    p.general_allowance = 40;
    p.evidence_bounty = 10 * MINE;
    p.fleet_stop_days = 5;
    // A person's day of 100 minutes among the script's few miners is thousands of MINE: the floor
    // is raised so that the ladder moves a few times inside one script.
    p.ladder_days = 12;
    p.ladder_floor_buy_ins = 250_000;
    p.newcomer_weeks = 1;
    // A band the pool crosses inside one script: 10,000 and 20,000 MINE at the first block.
    p.pool_floor_bps = 1;
    p.pool_top_bps = 2;
    p.notice_short_days = 1;
    p.notice_long_days = 3;
    // A rules upgrade may be named a few blocks ahead, so that a script crosses its height.
    p.upgrade_lead_blocks = 3;
    // A session key's day and life are a few dozen blocks, so that a script crosses both.
    p.key_day_blocks = 40;
    p.key_life_blocks = 300;
    // A change of owners waits a few dozen blocks, and a prompt's grant lasts a hundred. Three
    // owners fill an account, so that a script fills one.
    p.owners_most = 3;
    p.owner_wait_blocks = 30;
    p.prompt_life_blocks = 100;
    // The forward, staged: a day of an hour, a contract of twelve of them that settles on its
    // last five, the depth looked at every four, the bank every seven blocks. A script passes
    // through listings, steps of the floor and settlements.
    p.forward.day_ms = p.epoch_ms;
    p.forward.life_days = 12;
    p.forward.window_days = 5;
    p.forward.depth_days = 4;
    p.forward.bank_blocks = 7;
    p.forward.depth_least = 2_000 * MINE;
    p.forward.depth_most = 20_000 * MINE;
    p.forward.min_trade = MINE / 1_000;
    // The generator's books are admitted against `k_min` with no bank behind them, so what the
    // house cannot pay waits in its queue (`tests/properties_conservation.rs` funds it); the
    // bot pool's band is a share of all MINE in existence: a house of 100 million would put the
    // band out of a script's reach.
    // The spot liquidity, investors' and team's shares are left out too, and `all_mine` is what
    // the rest can issue.
    p.house.allocation = 0;
    p.perp_house_mine = 0;
    p.spot_liquidity_mine = 0;
    p.mm_guard_mine = 0;
    p.mm_guard = crate::MmGuardParams::off();
    p.investors_mine = 0;
    p.team_mine = 0;
    p.loss_claim_mine = 0;
    p.season1_points_mine = 0;
    p.bots_genesis_mine = 100 * MINE;
    p.treasury_genesis_mine = 0;
    p.spot_genesis_pool_mine = 0;
    p.grad_treasury_mine = 0;
    p.drop_graduation_enabled = false;
    p.odds_active = false;
    p.house_edge_lock_days = 1;
    p.house_solvent_streak_days = 1;
    p.fee_mint_lock_days = 1;
    p.ve_warmup_epochs = 2;
    p.ve_stream_epochs = 4;
    p.lp_reward_warmup_epochs = 2;
    p.all_mine = p.pool_mine + p.bots_genesis_mine + p.mined_cap;
    p
}

/// `quick_params` with the house bank funded at its settled allocation and its games on, so
/// generated blocks reach books, raises, steps, returns, settlements, the payout queue, the
/// daily closes, the reward index, the Hearth and jackpot pools (`tests/properties_conservation.rs`).
pub fn quick_params_house() -> Params {
    let mut p = quick_params();
    p.house.allocation = crate::HouseParams::settled().lp_target;
    p
}

/// `quick_params` for the chain of versions 0.3 to 0.8: the Ember, and no forward.
pub fn quick_params_ember() -> Params {
    let quick = quick_params();
    let ember = Params::with_ember(keys(), quick.genesis_ms);
    Params {
        pool_embers: ember.pool_embers,
        bank_embers: ember.bank_embers,
        incentive_embers: ember.incentive_embers,
        forward: ember.forward,
        house: ember.house,
        treasury_equal_credit: ember.treasury_equal_credit,
        spot_genesis_pool_mine: 0,
        grad_treasury_mine: 0,
        drop_graduation_enabled: false,
        odds_active: false,
        lp_fee_share_bps: 0,
        lp_reward_warmup_epochs: 0,
        loss_claim_max_rate_bps: 0,
        loss_claim_max_vlr: 0,
        loss_claim_ve_lock_bps: 0,
        odds_max_payout_bps_of_liquidity: 0,
        odds_oi_cap_bps_of_liquidity: 0,
        odds_skew_bps: 0,
        table_blind_seating: false,
        table_symmetric_stack: false,
        fee_mint_twap_bps: 0,
        fee_mint_lock_days: 0,
        faucet_lifetime_refill_cap: 0,
        faucet_pot_unlock_epochs: 0,
        faucet_zero_product_mint: false,
        house_max_edge_mint_bps: 0,
        house_edge_lock_days: 0,
        house_solvent_streak_days: 0,
        perp_oi_cap_bps_of_depth: 0,
        ve_stream_epochs: 0,
        ve_warmup_epochs: 0,
        ve_min_weight: 0,
        fee_router_enabled: ember.fee_router_enabled,
        faucet_top_up: ember.faucet_top_up,
        mining_daily_cap: ember.mining_daily_cap,
        mining_streak_boost_bps: ember.mining_streak_boost_bps,
        mining_streak_days: ember.mining_streak_days,
        rake_burn_bps: ember.rake_burn_bps,
        rake_places_bps: ember.rake_places_bps,
        rake_stakers_bps: ember.rake_stakers_bps,
        max_months: ember.max_months,
        bots_genesis_mine: 0,
        faucet_reserve: 0,
        all_mine: quick.pool_mine + 2 * quick.mined_cap,
        ..quick
    }
}

/// A trade with the forward: opening either side with some MINE, closing some shares, or
/// taking what is owed.
fn forward_body(g: &mut Script, s: &State, signer: AccountId, mine: Amount) -> TxBody {
    let side = if g.below(2) == 0 {
        Side::Buy
    } else {
        Side::Sell
    };
    let pos = s.positions.get(&signer);
    // An account with shares closes about half the time.
    let choice = match (pos.is_some(), g.below(8)) {
        (true, 0..=1) => 0,
        (true, 2..=6) => 4,
        (_, n) => n,
    };
    match choice {
        0..=3 => {
            let offer = match g.below(4) {
                0 => amount(g, mine),
                1 => mine / 3,
                2 => mine / 20,
                _ => (1 + g.below(30) as Amount) * MINE / 4,
            };
            // The least accepted: nothing, a little under what the pool gives now, or far over.
            let f = &s.forward;
            let fair = crate::forward::open(
                f.pool_buy,
                f.pool_sell,
                f.set,
                side,
                offer,
                s.params.swap_fee_bps,
            )
            .map_or(0, |o| o.shares);
            TxBody::FwdOpen {
                side,
                mine: offer,
                least: match g.below(4) {
                    0 | 1 => 0,
                    2 => fair / 100 * 99,
                    _ => fair.saturating_add(1),
                },
            }
        }
        4..=6 => {
            let (side, held) = match pos {
                Some(pos) if pos.buy > 0 => (Side::Buy, pos.buy),
                Some(pos) => (Side::Sell, pos.sell),
                None => (side, 0),
            };
            TxBody::FwdClose {
                side,
                shares: match g.below(4) {
                    0 => held,
                    1 => held / 2,
                    2 => held.saturating_add(1),
                    _ => 1 + g.word() as Amount,
                },
                least: if g.below(5) == 0 { Amount::MAX } else { 0 },
            }
        }
        _ => TxBody::FwdClaim,
    }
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
    // A chain with the forward trades it about a quarter of the time; every chain can reach
    // the house, the Hearth and the claims.
    let forward = usize::from(s.forward.contract != 0) * 10;
    let pick = g.below(26 + forward + 8);
    let body = if pick >= 26 + forward {
        house_body(g, s, signer, mine)
    } else if pick >= 26 {
        forward_body(g, s, signer, mine)
    } else {
        match pick {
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
                    Asset::Mine => {
                        crate::num::checked_mul_div(give, s.pool.embers, s.pool.mine.max(1))
                            .unwrap_or(0)
                    }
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
                    Asset::Mine => {
                        crate::num::checked_mul_div(give, s.pool.embers, s.pool.mine.max(1))
                            .unwrap_or(0)
                    }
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
            21..=24 => owner_body(g, s, signer),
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
        }
    };
    Tx {
        signer,
        nonce,
        body,
    }
}

/// The casino's own asks: a book at the house, a gift to the Hearth, a take from it, a claim
/// of accrued MINE, or now and then a book with deliberately wild terms.
fn house_body(g: &mut Script, s: &State, signer: AccountId, mine: Amount) -> TxBody {
    match g.below(8) {
        0..=3 => house_bet(g, s, signer, mine, false),
        4 => TxBody::HearthGive {
            amount: amount(g, mine),
        },
        5 => TxBody::HearthTake,
        6 => TxBody::HouseClaim,
        _ => house_bet(g, s, signer, mine, true),
    }
}

/// A book at a house table. Mostly shaped to be admitted: a game that is on, a stake the
/// account can cover, a maximum profit under A1 with room for A2 to A4. Some join a shared
/// round or a hand, some feed a jackpot pool, and the wild ones break the bounds on purpose.
fn house_bet(g: &mut Script, s: &State, signer: AccountId, mine: Amount, wild: bool) -> TxBody {
    let p = &s.params.house;
    // A game that is on, or now and then one that is not or does not exist.
    let on: Vec<u32> = (0..32).filter(|i| s.house.games & (1 << i) != 0).collect();
    let game = if !on.is_empty() && g.below(12) != 0 {
        GameId(crate::house::CASINO_FIRST + on[g.below(on.len())])
    } else {
        GameId(crate::house::CASINO_FIRST + g.below(40) as u32)
    };
    // A round number that is new, an old one, or one far ahead.
    let next = s.house.next_round;
    let round = match g.below(12) {
        0..=8 => next + g.below(3) as u64,
        9..=10 => next.saturating_sub(1 + g.below(3) as u64),
        _ => g.word(),
    };
    let long = g.below(5) == 0;
    // A stake the account may cover, or now and then more than it holds.
    let stake = if wild && g.below(3) == 0 {
        amount(g, mine)
    } else {
        match g.below(6) {
            0 => p.min_stake,
            1 => MINE * (1 + g.below(10) as Amount),
            2 => MINE * (10 + g.below(90) as Amount),
            3 => amount(g, mine.min(1_000 * MINE)),
            _ => MINE * (100 + g.below(900) as Amount),
        }
    };
    // At a game with a pool the feed must be exact, which a stake of whole MINE always makes.
    let pooled = s.house_pools.contains_key(&game);
    let stake = if pooled && !wild {
        (stake / MINE).max(1) * MINE
    } else {
        stake
    };
    // The most profit: usually well under A1 so A2 to A4 have room, sometimes near it or over.
    let k = crate::house::capacity(s);
    let cap = crate::num::part(k, if long { p.long_book_bps } else { p.book_bps });
    let max_profit = if wild && g.below(4) == 0 {
        amount(g, mine)
    } else {
        match g.below(10) {
            0..=5 => cap / (8 + g.below(40) as Amount),
            6..=7 => cap / (1 + g.below(4) as Amount),
            8 => cap + 1 + g.below(1_000) as Amount,
            _ => stake.saturating_mul(500),
        }
    };
    let most_stake = if wild && g.below(4) == 0 {
        stake
    } else {
        stake + max_profit / 500 + MINE / 10
    };
    let cost = match g.below(8) {
        0 => stake,
        1 => stake + 1,
        _ => stake / (1 + g.below(4) as Amount),
    };
    // A book alone, the first of a shared round, or one joining an open shared round.
    let (shared, returns) = match g.below(10) {
        0..=5 => (None, Vec::new()),
        6..=7 => (Some(round), round_returns(g, stake, max_profit)),
        _ => match s
            .house_shared
            .iter()
            .filter(|(_, sh)| sh.settled == 0 && sh.game == game)
            .map(|(id, _)| *id)
            .nth(g.below(4))
        {
            Some(id) => {
                let n = s.house_shared.get(&id).map_or(1, |sh| sh.returns.len());
                (Some(id), round_returns_n(g, stake, max_profit, n.max(1)))
            }
            None => (None, Vec::new()),
        },
    };
    // A hand of the account's own at this game, fresh or one already open.
    let hand = match g.below(12) {
        0..=8 => None,
        _ => {
            let open = s
                .house_rounds
                .values()
                .filter(|r| r.account == signer && r.game == game && r.shared.is_none())
                .find_map(|r| r.hand);
            Some(open.unwrap_or(round))
        }
    };
    let feed = match s.house_pools.get(&game) {
        Some(pool) => crate::jackpot::feed_of(&pool.terms, stake).unwrap_or(0),
        None => 0,
    };
    TxBody::HouseBet {
        round,
        game,
        stake,
        most_stake,
        max_profit,
        cost,
        cost_frac: if wild && g.below(20) == 0 {
            crate::house::SCALE
        } else {
            g.word() as u128 % (crate::house::SCALE / 100)
        },
        long,
        shared,
        returns,
        feed,
        hand,
    }
}

/// What one book of a shared round returns on each outcome: its stake everywhere, its profit
/// on one of them.
fn round_returns(g: &mut Script, stake: Amount, max_profit: Amount) -> Vec<Amount> {
    let n = 2 + g.below(3);
    round_returns_n(g, stake, max_profit, n)
}

fn round_returns_n(g: &mut Script, stake: Amount, max_profit: Amount, n: usize) -> Vec<Amount> {
    let mut returns = vec![stake; n];
    returns[g.below(n)] += max_profit / 2;
    returns
}

/// Something a session key is likely to be allowed: a buy-in at a low public tier, a leaving,
/// a small sale or a small tip.
fn small(g: &mut Script, s: &State) -> TxBody {
    let tier = g.below(2) as u8;
    match g.below(if s.forward.contract != 0 { 10 } else { 8 }) {
        8 => TxBody::FwdOpen {
            side: if g.below(2) == 0 {
                Side::Buy
            } else {
                Side::Sell
            },
            mine: (1 + g.below(40) as Amount) * MINE / 8,
            least: 0,
        },
        9 => TxBody::FwdClaim,
        0..=2 => TxBody::Enter {
            lobby: Lobby { tier, room: 0 },
        },
        3 => TxBody::Leave {
            lobby: Lobby { tier, room: 0 },
        },
        4 | 5 => TxBody::Swap {
            sell: if g.below(4) == 0 {
                Asset::Ember
            } else {
                Asset::Mine
            },
            amount: (1 + g.below(40) as Amount) * MINE / 8,
            min_out: 0,
        },
        _ => TxBody::Transfer {
            to: anyone(g),
            asset: Asset::Mine,
            amount: (1 + g.below(24) as Amount) * MINE / 8,
            tag: s.next_table,
        },
    }
}

/// A transaction as an item: signed by its account's key, or, half the time for an account
/// that has session keys, by one of them with that key's nonce, and then mostly asking for
/// something a session key may do. Now and then by a key the account never authorised.
fn signed(g: &mut Script, s: &State) -> Item {
    let mut tx = tx(g, s);
    let ring = s.keys.get(&tx.signer).filter(|ring| !ring.keys.is_empty());
    match (g.below(2), ring) {
        (0, Some(ring)) => {
            let live = ring.keys[g.below(ring.keys.len())];
            tx.nonce = if g.below(40) == 0 {
                live.nonce + 1
            } else {
                live.nonce
            };
            if g.below(4) != 0 {
                tx.body = small(g, s);
            }
            let key = if g.below(40) == 0 {
                id(SIGNING_KEYS[g.below(5)])
            } else {
                live.key
            };
            Item::Session { key, tx }
        }
        (0, None) if g.below(20) == 0 => Item::Session {
            key: id(SIGNING_KEYS[g.below(5)]),
            tx,
        },
        _ => {
            // The key the account is named by signs in its own form while it is an owner. An
            // account named by a passkey, or one whose own key has been removed, is signed for
            // through an owner's proof, and now and then so is any other: mostly by one of its
            // owners, sometimes by one that is not. A passkey mostly asks for what it may.
            let written = s.owner_set(&tx.signer);
            let own = Owner::Key(tx.signer.0);
            let own_key_owns = written.map_or(named(tx.signer) == own, |set| {
                set.at(s.height + 1).contains(&own)
            });
            if own_key_owns && g.below(16) != 0 {
                return Item::Tx(tx);
            }
            let by = match written {
                Some(set) if g.below(8) != 0 => set.owners[g.below(set.owners.len())],
                None if g.below(8) != 0 => named(tx.signer),
                _ => an_owner(g, tx.signer),
            };
            let asks = match by {
                Owner::Passkey(_) => g.below(8) != 0,
                Owner::Key(_) => g.below(3) == 0,
            };
            if asks {
                tx.body = owner_body(g, s, tx.signer);
            }
            Item::Owner {
                by,
                home: home_of(&by),
                tx,
            }
        }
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
    match g.below(16) {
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
                refundable: g.below(4) != 0,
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
            } else if table.refundable {
                TableInput::Settle { table: *id, split }
            } else if g.below(2) == 0 {
                // Half the time an ordinary settle on a non-refundable table: it must refuse —
                // the table's only way out is `SettlePot`.
                TableInput::Settle { table: *id, split }
            } else {
                // `SettlePot` pays the pool less the rake on `pot`; the per-seat ledger must
                // sum to that rake exactly (the attribution is the game's — the kernel checks
                // the sum), so the whole rake sits on the first seat here.
                let pot = table.pool;
                let rake = crate::rules::rake_of(
                    pot,
                    s.params.rake_burn_bps,
                    s.params.rake_places_bps,
                    s.params.rake_stakers_bps,
                );
                let mut rake_by_seat = vec![0; table.seats.len()];
                if let Some(first) = rake_by_seat.first_mut() {
                    *first = rake.burned + rake.places + rake.stakers;
                }
                TableInput::SettlePot {
                    table: *id,
                    pot,
                    split,
                    rake_by_seat,
                }
            }
        }
        6 | 7 => {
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
        8 => house_settle(g, s),
        9 => house_raise(g, s),
        10 => house_step(g, s),
        11 => house_return(g, s),
        12 => house_pool(g, s),
        _ => house_pool_end(g, s),
    }
}

/// The round a house item names: an open one, or now and then a number that is not.
fn house_round(g: &mut Script, s: &State) -> u64 {
    if s.house_rounds.is_empty() || g.below(8) == 0 {
        return s.house.next_round + g.below(3) as u64;
    }
    let rounds: Vec<u64> = s.house_rounds.keys().copied().collect();
    rounds[g.below(rounds.len())]
}

/// A book decided by the house layer: what it returns, the stake included, and the jackpot
/// draw its feed needs.
fn house_settle(g: &mut Script, s: &State) -> TableInput {
    let round = house_round(g, s);
    let (stake, most) = s
        .house_rounds
        .get(&round)
        .map_or((0, 0), |r| (r.stake, r.max_profit));
    let most_ret = stake.saturating_add(most);
    let returned = match g.below(8) {
        0 => 0,
        1..=3 => stake / (1 + g.below(4) as Amount),
        4..=5 => most_ret,
        6 => amount(g, most_ret.saturating_add(MINE)),
        _ => stake + most / (1 + g.below(3) as Amount),
    };
    let jackpot = s.house_rounds.get(&round).and_then(|r| {
        if r.feed == 0 {
            return None;
        }
        let pool = s.house_pools.get(&r.game)?;
        let (delta, _) = crate::jackpot::parts(&pool.terms, r.feed);
        let (at, draw, lit) = match crate::jackpot::draw_range(pool, delta) {
            Some(n) => (pool.balance, (g.word() as u128) % n, g.below(10) == 0),
            None => (pool.balance, 0, g.below(10) == 0),
        };
        Some(crate::input::JackpotDraw { at, draw, lit })
    });
    TableInput::HouseSettle {
        round,
        returned,
        jackpot,
    }
}

/// A player's choice adds to an open round's stake.
fn house_raise(g: &mut Script, s: &State) -> TableInput {
    let round = house_round(g, s);
    let room = s
        .house_rounds
        .get(&round)
        .map_or(0, |r| r.most_stake.saturating_sub(r.stake));
    let amount = match g.below(6) {
        0 => room,
        1 => room / 2,
        2 => 1 + g.below(100) as Amount * MINE / 10,
        3 => room + 1 + g.below(10) as Amount,
        _ => amount(g, room.max(MINE)),
    };
    TableInput::HouseRaise {
        round,
        amount,
        key: if g.below(4) == 0 {
            Some(id(SESSION_KEYS[g.below(3)]))
        } else {
            None
        },
    }
}

/// A step of an open round was drawn.
fn house_step(g: &mut Script, s: &State) -> TableInput {
    let round = house_round(g, s);
    let (stake, most) = s
        .house_rounds
        .get(&round)
        .map_or((0, 0), |r| (r.stake, r.max_profit));
    TableInput::HouseStep {
        round,
        cost: match g.below(5) {
            0 => stake.saturating_add(most),
            1 => stake / (1 + g.below(4) as Amount),
            _ => amount(g, stake.saturating_add(most).max(MINE)),
        },
        cost_frac: if g.below(15) == 0 {
            crate::house::SCALE + g.word() as u128 % crate::house::SCALE
        } else {
            g.word() as u128 % (crate::house::SCALE / 100)
        },
    }
}

/// An undecided book goes back whole.
fn house_return(g: &mut Script, s: &State) -> TableInput {
    TableInput::HouseReturn {
        round: house_round(g, s),
    }
}

/// A game's jackpot pool takes its terms, once.
fn house_pool(g: &mut Script, s: &State) -> TableInput {
    let game = GameId(crate::house::CASINO_FIRST + g.below(12) as u32);
    if let Some(pool) = s.house_pools.get(&game) {
        if g.below(3) != 0 {
            return TableInput::HousePool {
                game,
                terms: pool.terms,
            };
        }
    }
    let ceiling = MINE * (100 + g.below(9_000) as Amount);
    TableInput::HousePool {
        game,
        terms: crate::state::PoolTerms {
            feed_bps: 10 + g.below(900) as u16,
            reserve_bps: g.below(9_000) as u16,
            ceiling,
            start: ceiling / (2 + g.below(8) as Amount),
            end: if g.below(2) == 0 {
                crate::state::PoolEnd::Draw
            } else {
                crate::state::PoolEnd::Roll(GameId(crate::house::CASINO_FIRST + g.below(12) as u32))
            },
        },
    }
}

/// A game that ended pays its pool out.
fn house_pool_end(g: &mut Script, s: &State) -> TableInput {
    let games: Vec<GameId> = s.house_pools.keys().copied().collect();
    if games.is_empty() {
        return TableInput::HousePoolEnd {
            game: GameId(crate::house::CASINO_FIRST + g.below(12) as u32),
            pick: g.word() as Amount,
        };
    }
    let game = games[g.below(games.len())];
    let weight = s
        .house_pools
        .get(&game)
        .map_or(0, crate::jackpot::end_weight);
    TableInput::HousePoolEnd {
        game,
        pick: if weight == 0 {
            g.word() as Amount
        } else {
            g.word() as Amount % weight
        },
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
    let mins = s.params.minutes.clamp(1, 64);
    let all = if mins >= 64 {
        u64::MAX
    } else {
        (1u64 << mins) - 1
    };
    let shares = miners
        .into_iter()
        .map(|n| MinerShare {
            account: id(n),
            minutes: match g.below(4) {
                0 => all,
                1 => g.word() & all,
                2 => 1u64 << g.below(mins as usize),
                _ => (g.word() & all) | if g.below(20) == 0 { 1 << 63 } else { 0 },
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
    let mins = s.params.minutes.clamp(1, 64) as usize;
    MinuteShares {
        epoch: match g.below(8) {
            0 => s.epoch + 1,
            1 | 2 => s.epoch.saturating_sub(1),
            3 => s.mining.next_epoch,
            _ => s.epoch,
        },
        minute: g.below(mins + 1) as u8,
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
    match g.below(8) {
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
        5 => ChainInput::HouseGame {
            game: GameId(crate::house::CASINO_FIRST + g.below(12) as u32),
            on: g.below(3) != 0,
        },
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
        14 => {
            s.params.epoch_ms
                * if g.below(3) == 0 {
                    s.params.day_epochs + 1
                } else {
                    (s.params.day_epochs / 4).max(1)
                }
        }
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
            0..=8 => signed(g, s),
            9..=11 => Item::Table(table_input(g, s)),
            12 => Item::Mining(mining(g, s)),
            13 => Item::Minute(minute(g, s)),
            14 => Item::Check(check(g, s)),
            15 if g.below(2) == 0 => Item::FirstCheck(FirstCheck {
                account: miners(g).first().copied().unwrap_or(id(1)),
            }),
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
    // The seed's mood byte and the low bytes of its direction: all a staged bank reads.
    let mut seed = [0u8; 32];
    if s.forward.contract != 0 {
        for i in [0, 15, 16] {
            seed[i] = g.byte();
        }
    }
    BlockInputs {
        height,
        time_ms,
        beacon,
        seed,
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
    /// Transactions of session keys carried out.
    pub session_txs: u64,
    /// Transactions of session keys refused.
    pub session_refused: u64,
    /// Transactions signed through an owner's proof carried out.
    pub owner_txs: u64,
    /// Blocks after which some account had more than one owner.
    pub many_owners: u64,
    /// Trades of accounts with the forward's pool.
    pub fwd_trades: u64,
    /// Of those, closes.
    pub fwd_closes: u64,
    /// Trades of the forward's bank.
    pub fwd_bank_trades: u64,
    /// Steps of the forward's floor.
    pub fwd_steps: u64,
    /// Contracts of the forward settled.
    pub fwd_settled: u64,
    /// Accounts paid what the forward owed them by a claim.
    pub fwd_paid: u64,
    /// House books settled by the house layer.
    pub house_settled: u64,
    /// House books returned whole.
    pub house_returned: u64,
    /// Steps drawn in open house rounds.
    pub house_stepped: u64,
    /// Raises of open house rounds.
    pub house_raised: u64,
    /// Books whose feed moved a jackpot pool.
    pub jackpots: u64,
    /// Jackpot pools that ended.
    pub jackpot_ends: u64,
    /// Gifts to the Hearth.
    pub hearth_given: u64,
    /// Takes from the Hearth.
    pub hearth_taken: u64,
    /// Claims of accrued MINE.
    pub house_claimed: u64,
    /// Queue entries paid.
    pub house_queue_paid: u64,
    /// Daily closes of the house.
    pub house_closed: u64,
    /// House asks (books, hearth, claims) a block carried out, not refused.
    pub house_txs: u64,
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

/// One block applied to a copy of a state, with no check of the invariants: for a test that
/// begins from a state made wrong by hand, to show what the kernel does with it.
pub fn step_unchecked(state: &State, inputs: &BlockInputs) -> (State, Vec<Effect>) {
    let mut next = state.clone();
    let effects = crate::apply::step(&mut next, inputs);
    (next, effects)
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
        if !matches!(effects.as_slice(), [Effect::BlockRefused(_)]) {
            for (i, item) in inputs.items.iter().enumerate() {
                let refused = effects
                    .iter()
                    .any(|e| matches!(e, Effect::Refused { item, .. } if *item as usize == i));
                if matches!(item, Item::Owner { .. }) && !refused {
                    reached.owner_txs += 1;
                }
                if matches!(item, Item::Session { .. }) {
                    if refused {
                        reached.session_refused += 1;
                    } else {
                        reached.session_txs += 1;
                    }
                }
                let house_ask = match item {
                    Item::Tx(tx) | Item::Session { tx, .. } | Item::Owner { tx, .. } => {
                        matches!(
                            tx.body,
                            TxBody::HouseBet { .. }
                                | TxBody::HearthGive { .. }
                                | TxBody::HearthTake
                                | TxBody::HouseClaim
                        )
                    }
                    _ => false,
                };
                if house_ask && !refused {
                    reached.house_txs += 1;
                }
            }
        }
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
                Effect::FwdTraded { account: None, .. } => reached.fwd_bank_trades += 1,
                Effect::FwdTraded { opened, .. } => {
                    reached.fwd_trades += 1;
                    if !*opened {
                        reached.fwd_closes += 1;
                    }
                }
                Effect::FwdStepped { .. } => reached.fwd_steps += 1,
                Effect::FwdSettled { .. } => reached.fwd_settled += 1,
                Effect::FwdPaid { .. } => reached.fwd_paid += 1,
                Effect::HouseSettled { .. } => reached.house_settled += 1,
                Effect::HouseReturned { .. } => reached.house_returned += 1,
                Effect::HouseStepped { .. } => reached.house_stepped += 1,
                Effect::HouseRaised { .. } => reached.house_raised += 1,
                Effect::Jackpot { fed, .. } if *fed > 0 => reached.jackpots += 1,
                Effect::JackpotEnded { .. } => reached.jackpot_ends += 1,
                Effect::HearthGiven { .. } => reached.hearth_given += 1,
                Effect::HearthTaken { .. } => reached.hearth_taken += 1,
                Effect::HouseClaimed { .. } => reached.house_claimed += 1,
                Effect::HouseQueuePaid { .. } => reached.house_queue_paid += 1,
                Effect::HouseClosed { .. } => reached.house_closed += 1,
                _ => {}
            }
        }
        if next
            .keys
            .iter()
            .any(|(id, _)| next.owner_set(id).is_some_and(|set| set.owners.len() > 1))
        {
            reached.many_owners += 1;
        }
        reached.blocks += 1;
        state = next;
    }
    Ok((state, reached))
}

/// One Ember, for tests.
pub const ONE_EMBER: Amount = EMBER;
