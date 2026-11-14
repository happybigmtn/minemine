//! What the rule-by-rule tests share: a chain that applies one block at a time and checks every
//! invariant after each, the ways to make a block's items, and the walk through the prologue.
//!
//! Every test drives the kernel through `mine_kernel::apply` and nothing else. Expected numbers are
//! worked out in the tests with plain integers; where a product of two amounts does not fit in 128
//! bits, `ratio` below computes it by a method of its own, not the kernel's.
#![allow(dead_code)]

use std::collections::BTreeMap;

use mine_kernel::invariants::check_block;
use mine_kernel::testkit::{id, keys};
use mine_kernel::{
    apply, AccountId, Amount, Asset, Beacon, BlockInputs, ChainInput, Effect, GameId, Item, Lobby,
    MinerShare, MiningClose, Params, Refusal, RuleAccount, State, TableId, TableInput, Tx, TxBody,
};

/// The time of the first block in every test chain.
pub const GENESIS_MS: u64 = 1_000_000;
/// One minute.
pub const MINUTE: u64 = 60_000;
/// One mining epoch.
pub const HOUR: u64 = 3_600_000;
/// One day.
pub const DAY: u64 = 24 * HOUR;
/// Every minute of an epoch.
pub const ALL_MINUTES: u64 = (1 << 60) - 1;
/// The public lobby of the lowest tier: 1 MINE, where bots sit and bound MINE may be played.
pub const LOWEST: Lobby = Lobby { tier: 0, room: 0 };

/// The public lobby of a tier above the lowest, seated by the chain's shuffle.
pub fn batched(tier: u8) -> Lobby {
    assert!(tier > 0);
    Lobby { tier, room: 0 }
}

/// A private room.
pub fn room(tier: u8, room: u64) -> Lobby {
    assert!(room > 0);
    Lobby { tier, room }
}

/// An ordinary account.
pub fn u(n: u8) -> AccountId {
    assert!(
        (1..100).contains(&n),
        "100 and above are the project's keys"
    );
    id(n)
}

/// The treasury's key.
pub fn treasury() -> AccountId {
    id(100)
}

/// The faucet operator's key.
pub fn faucet_operator() -> AccountId {
    id(101)
}

/// One of the three bot keys.
pub fn bot(n: u8) -> AccountId {
    assert!(n < 3);
    id(110 + n)
}

/// One of the two fleet accounts.
pub fn fleet(n: u8) -> AccountId {
    assert!(n < 2);
    id(120 + n)
}

/// The parameters as the design settles them, with the bot pool's band switched off: at the
/// proposed band the pool is under its floor for the whole of a short test, and every MINE of
/// staking revenue would go to it. The tests of the band (`rules_pool.rs`) use `banded`.
pub fn settled() -> Params {
    let mut p = banded();
    p.pool_top_bps = 0;
    p
}

/// The parameters exactly as the design settles them, the proposed band included.
pub fn banded() -> Params {
    let mut p = Params::with_ember(keys(), GENESIS_MS);
    // No house bank: the tests of every other rule count all MINE without it, and
    // `rules_house.rs` gives the house its allocation.
    p.house.allocation = 0;
    p
}

/// The mask of `count` minutes beginning at minute `from`.
pub fn minutes(from: u32, count: u32) -> u64 {
    assert!(count >= 1 && from + count <= 60);
    ((1u64 << count) - 1) << from
}

/// The closing of a mining epoch. The shares are put in rising order of account, as the kernel requires.
pub fn close(epoch: u64, shares: &[(AccountId, u64)]) -> Item {
    let mut shares: Vec<MinerShare> = shares
        .iter()
        .map(|&(account, minutes)| MinerShare { account, minutes })
        .collect();
    shares.sort_by_key(|share| share.account);
    Item::Mining(MiningClose { epoch, shares })
}

/// A beacon whose first byte (the bank's mood) is `mood`, whose draw of direction is zero and
/// whose draw of the payment's hour is zero.
pub fn beacon(epoch: u64, mood: u8) -> Beacon {
    beacon_with(epoch, mood, 0, 0)
}

/// A beacon with each of its three draws named: byte 0 the mood, bytes 1 to 16 the direction,
/// bytes 17 and 18 the hour of the day's payment.
pub fn beacon_with(epoch: u64, mood: u8, direction: u128, hour: u16) -> Beacon {
    let mut value = [0u8; 32];
    value[0] = mood;
    value[1..17].copy_from_slice(&direction.to_be_bytes());
    value[17..19].copy_from_slice(&hour.to_be_bytes());
    Beacon { epoch, value }
}

/// A transfer of MINE.
pub fn transfer(to: AccountId, amount: Amount) -> TxBody {
    TxBody::Transfer {
        to,
        asset: Asset::Mine,
        amount,
        tag: 0,
    }
}

/// A transfer of Embers.
pub fn send_embers(to: AccountId, amount: Amount) -> TxBody {
    TxBody::Transfer {
        to,
        asset: Asset::Ember,
        amount,
        tag: 0,
    }
}

/// A swap in the block's batch.
pub fn swap(sell: Asset, amount: Amount, min_out: Amount) -> TxBody {
    TxBody::Swap {
        sell,
        amount,
        min_out,
    }
}

/// Entering a lobby.
pub fn enter(lobby: Lobby) -> TxBody {
    TxBody::Enter { lobby }
}

/// Seating keys at a new table.
pub fn open(table: u64, game: u32, lobby: Lobby, seats: &[AccountId]) -> Item {
    Item::Table(TableInput::Open {
        table: TableId(table),
        game: GameId(game),
        lobby,
        seats: seats.to_vec(),
    })
}

/// Dividing a table's pool.
pub fn settle(table: u64, split: Vec<Amount>) -> Item {
    Item::Table(TableInput::Settle {
        table: TableId(table),
        split,
    })
}

/// `a * b / d` rounded down, where the product may pass 128 bits. This is the tests' own
/// arithmetic: it peels whole multiples of `d` off both factors and then doubles and adds, and
/// shares nothing with `mine_kernel::num`.
pub fn ratio(a: u128, b: u128, d: u128) -> u128 {
    assert!(
        d > 0 && d < 1 << 126,
        "the tests' ratio needs room to double"
    );
    let (qa, ra) = (a / d, a % d);
    let (qb, rb) = (b / d, b % d);
    // a * b = (qa*d + ra) * b = qa*b*d + ra*(qb*d + rb) = (qa*b + ra*qb)*d + ra*rb.
    let whole = qa
        .checked_mul(b)
        .and_then(|v| v.checked_add(ra.checked_mul(qb)?))
        .expect("the ratio does not fit");
    // ra * rb / d, with both under d: build ra * rb one bit of rb at a time, as quotient and remainder.
    let (mut quotient, mut remainder) = (0u128, 0u128);
    for bit in (0..128).rev() {
        quotient = quotient.checked_mul(2).expect("the ratio does not fit");
        remainder *= 2;
        if remainder >= d {
            remainder -= d;
            quotient += 1;
        }
        if rb >> bit & 1 == 1 {
            remainder += ra;
            if remainder >= d {
                remainder -= d;
                quotient += 1;
            }
        }
    }
    whole.checked_add(quotient).expect("the ratio does not fit")
}

/// Every refusal a block reported, as (item, why). A refused block or beacon is item `u32::MAX`.
pub fn refusals(effects: &[Effect]) -> Vec<(u32, Refusal)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Refused { item, why } => Some((*item, *why)),
            Effect::BlockRefused(why) | Effect::BeaconRefused(why) => Some((u32::MAX, *why)),
            _ => None,
        })
        .collect()
}

/// Fails if the block refused anything.
pub fn assert_clean(effects: &[Effect]) {
    assert_eq!(refusals(effects), vec![], "the block refused something");
}

/// The one effect of a block that `pick` chooses.
pub fn the<T>(effects: &[Effect], pick: impl Fn(&Effect) -> Option<T>) -> T {
    let mut found: Vec<T> = effects.iter().filter_map(pick).collect();
    assert_eq!(
        found.len(),
        1,
        "expected exactly one such effect in {effects:?}"
    );
    found.remove(0)
}

/// The block's `DayPaid`, whole.
pub fn day_paid(effects: &[Effect]) -> Effect {
    the(effects, |e| {
        matches!(e, Effect::DayPaid { .. }).then(|| e.clone())
    })
}

/// The block's `BatchCleared`, whole.
pub fn batch_cleared(effects: &[Effect]) -> Effect {
    the(effects, |e| {
        matches!(e, Effect::BatchCleared { .. }).then(|| e.clone())
    })
}

/// How many effects of a block satisfy `is`.
pub fn count(effects: &[Effect], is: impl Fn(&Effect) -> bool) -> usize {
    effects.iter().filter(|e| is(e)).count()
}

/// A chain under test: a state, advanced one block at a time through `apply`.
#[derive(Clone)]
pub struct Chain {
    /// The state after the last block.
    pub s: State,
}

impl Chain {
    /// A chain at genesis with the given parameters.
    pub fn new(params: Params) -> Chain {
        Chain {
            s: State::genesis(params).expect("the parameters begin a chain"),
        }
    }

    /// A chain at genesis with the settled parameters.
    pub fn settled() -> Chain {
        Chain::new(settled())
    }

    /// Applies a block exactly as given, checks every invariant, and keeps the new state.
    pub fn apply(&mut self, inputs: &BlockInputs) -> Vec<Effect> {
        let before = self.s.clone();
        let (after, effects) = apply(&before, inputs);
        assert_eq!(before, self.s, "apply changed the state it was given");
        if let Err(breach) = check_block(&before, &after, &effects) {
            panic!("invariant broken at height {}: {breach:?}", inputs.height);
        }
        self.s = after;
        effects
    }

    /// The next block at `time_ms`.
    pub fn at(&mut self, time_ms: u64, beacon: Option<Beacon>, items: Vec<Item>) -> Vec<Effect> {
        let inputs = BlockInputs {
            height: self.s.height + 1,
            time_ms,
            beacon,
            seed: [0; 32],
            items,
        };
        self.apply(&inputs)
    }

    /// The next block at the same time as the last.
    pub fn block(&mut self, items: Vec<Item>) -> Vec<Effect> {
        self.at(self.s.time_ms, None, items)
    }

    /// The next block `dt_ms` after the last.
    pub fn after(&mut self, dt_ms: u64, items: Vec<Item>) -> Vec<Effect> {
        self.at(self.s.time_ms + dt_ms, None, items)
    }

    /// The time at which an hour of a day begins.
    pub fn time_of(&self, day: u64, hour: u64) -> u64 {
        let p = &self.s.params;
        p.genesis_ms + (day * p.day_epochs + hour) * p.epoch_ms
    }

    /// The next block at the first millisecond of an hour of a day.
    pub fn goto(&mut self, day: u64, hour: u64, items: Vec<Item>) -> Vec<Effect> {
        let time = self.time_of(day, hour);
        assert!(time >= self.s.time_ms, "the tests do not go back in time");
        self.at(time, None, items)
    }

    /// The same, with a beacon for that hour.
    pub fn goto_with(&mut self, day: u64, hour: u64, beacon: Beacon) -> Vec<Effect> {
        let time = self.time_of(day, hour);
        assert!(time >= self.s.time_ms, "the tests do not go back in time");
        self.at(time, Some(beacon), vec![])
    }

    /// The next block at the same time, carrying a beacon and nothing else.
    pub fn land(&mut self, beacon: Beacon) -> Vec<Effect> {
        self.at(self.s.time_ms, Some(beacon), vec![])
    }

    /// A block at the same time whose items must all be accepted.
    pub fn ok(&mut self, items: Vec<Item>) -> Vec<Effect> {
        let effects = self.block(items);
        assert_clean(&effects);
        effects
    }

    /// One accepted transaction, alone in a block at the same time.
    pub fn run(&mut self, signer: AccountId, body: TxBody) -> Vec<Effect> {
        let item = self.tx(signer, body);
        self.ok(vec![item])
    }

    /// One accepted decision of the chain's own rules.
    pub fn chain(&mut self, input: ChainInput) -> Vec<Effect> {
        self.ok(vec![Item::Chain(input)])
    }

    /// A transaction signed with the signer's nonce as the state has it.
    pub fn tx(&self, signer: AccountId, body: TxBody) -> Item {
        Item::Tx(Tx {
            signer,
            nonce: self.nonce_of(signer),
            body,
        })
    }

    /// Transactions for one block, each signer's nonces counting up from the state's.
    pub fn txs(&self, list: &[(AccountId, TxBody)]) -> Vec<Item> {
        let mut next: BTreeMap<AccountId, u64> = BTreeMap::new();
        list.iter()
            .map(|(signer, body)| {
                let nonce = next.entry(*signer).or_insert(self.nonce_of(*signer));
                let item = Item::Tx(Tx {
                    signer: *signer,
                    nonce: *nonce,
                    body: body.clone(),
                });
                *nonce += 1;
                item
            })
            .collect()
    }

    /// A transaction whose nonce is right and whose own rule refuses it, alone in a block at the
    /// same time. Asserts the exact refusal, and that the state changed in nothing but what the
    /// kernel documents: the height, the signer's nonce, and the signer's count in its lane.
    pub fn refuse_tx(&mut self, signer: AccountId, body: TxBody, why: Refusal) {
        let play = matches!(
            body,
            TxBody::Enter { .. }
                | TxBody::Leave { .. }
                | TxBody::HouseBet { .. }
                | TxBody::HouseClaim
        );
        let before = self.s.clone();
        let item = self.tx(signer, body);
        let effects = self.block(vec![item]);
        assert_eq!(effects, vec![Effect::Refused { item: 0, why }]);
        let mut expected = before;
        expected.height += 1;
        let epoch = expected.epoch;
        let account = expected
            .accounts
            .get_mut(&signer)
            .expect("the signer has an account");
        account.nonce += 1;
        if !play {
            if account.lane.general_epoch != epoch {
                account.lane.general_epoch = epoch;
                account.lane.general = 0;
            }
            account.lane.general += 1;
        }
        assert_eq!(
            self.s, expected,
            "a refused transaction changed more than its signer's nonce and lane"
        );
    }

    /// An item refused before anything is spent: a table, mining or chain item, or a transaction
    /// stopped at its account, nonce, lane or allowance. Asserts the exact refusal and that
    /// nothing but the height changed.
    pub fn refuse_item(&mut self, item: Item, why: Refusal) {
        let before = self.s.clone();
        let effects = self.block(vec![item]);
        assert_eq!(effects, vec![Effect::Refused { item: 0, why }]);
        let mut expected = before;
        expected.height += 1;
        assert_eq!(
            self.s, expected,
            "a refused item changed more than the height"
        );
    }

    /// A block refused whole. Asserts the exact refusal and that the state is as it was.
    pub fn refuse_block(&mut self, inputs: &BlockInputs, why: Refusal) {
        let before = self.s.clone();
        let effects = self.apply(inputs);
        assert_eq!(effects, vec![Effect::BlockRefused(why)]);
        assert_eq!(self.s, before, "a refused block changed the state");
    }

    /// A beacon refused, alone in a block at the same time. Asserts the exact refusal and that
    /// nothing but the height changed.
    pub fn refuse_beacon(&mut self, beacon: Beacon, why: Refusal) {
        let before = self.s.clone();
        let effects = self.land(beacon);
        assert_eq!(effects, vec![Effect::BeaconRefused(why)]);
        let mut expected = before;
        expected.height += 1;
        assert_eq!(
            self.s, expected,
            "a refused beacon changed more than the height"
        );
    }

    /// Closes the next mining epoch with these shares, moving time forward only as far as the
    /// epoch needs to be creditable (two epochs after it).
    pub fn mine(&mut self, shares: &[(AccountId, u64)]) -> Vec<Effect> {
        let p = &self.s.params;
        let epoch = self.s.mining.next_epoch;
        let ready = p.genesis_ms + (epoch + p.credit_after_epochs) * p.epoch_ms;
        let time = self.s.time_ms.max(ready);
        let effects = self.at(time, None, vec![close(epoch, shares)]);
        assert_clean(&effects);
        effects
    }

    /// Gives each account whole minutes of the next epoch to itself, so each is credited exactly
    /// its minutes times the minute's pool: 250 MINE a minute in the first era.
    pub fn fund(&mut self, who: &[(AccountId, u32)]) -> Vec<Effect> {
        let mut from = 0;
        let mut shares = Vec::new();
        for &(account, count) in who {
            shares.push((account, minutes(from, count)));
            from += count;
        }
        let effects = self.mine(&shares);
        // Mined MINE arrives bound, and only play at a public table frees it (GDD 9.1). The tests
        // of other rules need ordinary MINE to begin with, so this frees what was just mined by
        // hand: it moves it from one field of the account to the other and changes no sum.
        for &(account, _) in who {
            let account = self.s.accounts.get_mut(&account).expect("it was credited");
            account.mine += core::mem::take(&mut account.mined);
        }
        effects
    }

    /// Mines with one fleet account, every minute, until tables and the faucet are open. What the
    /// fleet mines goes to the faucet's account and the bot pool 2 : 1, which is what opens both.
    /// On the settled parameters tables open in the twelfth epoch and the faucet in the fourteenth.
    pub fn open_tables(&mut self) {
        let mut epochs = 0;
        while self.s.opened.tables_day == 0 || !self.s.opened.faucet {
            self.mine(&[(fleet(0), ALL_MINUTES)]);
            epochs += 1;
            assert!(epochs < 1_000, "tables never opened");
        }
        assert!(self.s.opened.faucet);
    }

    /// Goes to the first hour of the day staking opens, with tables already open.
    pub fn open_staking(&mut self) {
        assert!(self.s.opened.tables_day > 0, "open tables first");
        let day = self.s.opened.tables_day - 1 + self.s.params.staking_after_days;
        if !self.s.opened.staking {
            self.goto(day.max(self.s.day), 0, vec![]);
        }
        assert!(self.s.opened.staking);
    }

    /// Enters each key into the lobby and seats them all at a new table, in one block.
    pub fn seat(&mut self, table: u64, game: u32, lobby: Lobby, keys: &[AccountId]) {
        let enters: Vec<(AccountId, TxBody)> = keys.iter().map(|k| (*k, enter(lobby))).collect();
        let mut items = self.txs(&enters);
        items.push(open(table, game, lobby, keys));
        self.ok(items);
    }

    /// Divides a table's pool, which must be accepted.
    pub fn settle(&mut self, table: u64, split: Vec<Amount>) -> Vec<Effect> {
        self.ok(vec![settle(table, split)])
    }

    /// An account's nonce; zero if it has no account.
    pub fn nonce_of(&self, who: AccountId) -> u64 {
        self.s.accounts.get(&who).map_or(0, |a| a.nonce)
    }

    /// An account's ordinary MINE.
    pub fn mine_of(&self, who: AccountId) -> Amount {
        self.s.accounts.get(&who).map_or(0, |a| a.mine)
    }

    /// An account's mined MINE that is still bound: checked, and not yet checked.
    pub fn mined_of(&self, who: AccountId) -> (Amount, Amount) {
        self.s
            .accounts
            .get(&who)
            .map_or((0, 0), |a| (a.mined, a.fresh))
    }

    /// All the MINE an account holds that mining could have credited: ordinary and mined.
    pub fn credited_of(&self, who: AccountId) -> Amount {
        let (mined, fresh) = self.mined_of(who);
        self.mine_of(who) + mined + fresh
    }

    /// An account's bound MINE.
    pub fn bound_of(&self, who: AccountId) -> Amount {
        self.s.accounts.get(&who).map_or(0, |a| a.bound)
    }

    /// An account's Embers.
    pub fn embers_of(&self, who: AccountId) -> Amount {
        self.s.accounts.get(&who).map_or(0, |a| a.embers)
    }

    /// An account's rake credits.
    pub fn credits_of(&self, who: AccountId) -> Amount {
        self.s.accounts.get(&who).map_or(0, |a| a.credits)
    }

    /// What an account has staked and earning.
    pub fn staked_of(&self, who: AccountId) -> Amount {
        self.s.stakes.get(&who).map_or(0, |x| x.staked)
    }

    /// A rule-bound account's balance.
    pub fn rule(&self, account: RuleAccount) -> Amount {
        self.s.rule_balance(account)
    }
}
