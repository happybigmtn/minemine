//! The kernel's state: everything that holds MINE or Embers, and the few numbers the rules read.
//! Every collection is ordered, so walking one is the same on every machine, and every keyed
//! collection is a `store::Map` or a `store::Set`: one interface, with a store a model checker can
//! walk beneath it when the kernel is being checked (GDD 10.2; decision 54).

use crate::store::{Map, Set};

use crate::num::Amount;
use crate::params::Params;
use crate::types::{
    AccountId, Asset, AssetId, BusinessId, GameId, Lobby, Payee, PlaceHolder, ProductId,
    RuleAccount, TableId, TableKind,
};

/// What an account does with Embers when they are paid to it (GDD 9.12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EmberRule {
    /// Keep them.
    #[default]
    Hold,
    /// Sell them for MINE in the block they arrive.
    Swap,
    /// Leave them as the account's waiting swap, to be sold when one Ember buys at least
    /// `Instructions::embers_level` MINE.
    ///
    /// The level is a field beside this choice and not a payload of it: an enum that carries a
    /// 128-bit number inside a map's value crashes the Kani compiler (`chain/proofs/README.md`).
    SwapAt,
}

/// An account's standing instructions: a few numbers, read when money arrives (GDD 9.12, 9.13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Instructions {
    /// Of a mining share, the basis points staked.
    pub mining_stake_bps: u16,
    /// Of a mining share, the basis points swapped for Embers.
    pub mining_swap_bps: u16,
    /// Of winnings, the basis points staked.
    pub win_stake_bps: u16,
    /// Of winnings, the basis points swapped for Embers.
    pub win_swap_bps: u16,
    /// Of winnings, the basis points sent to `win_send_to`: an allowance.
    pub win_send_bps: u16,
    /// Who the allowance goes to.
    pub win_send_to: Option<AccountId>,
    /// What happens to Embers when they are paid.
    pub embers: EmberRule,
    /// Whether MINE bought with those Embers is then staked.
    pub embers_then_stake: bool,
    /// For `EmberRule::SwapAt`: the least MINE one whole Ember must buy, in the smallest unit of MINE.
    pub embers_level: Amount,
    /// The term, in months, that a stake made by instruction carries once stakes need one.
    pub stake_months: u8,
}

/// The windows the allowances are counted in (Economics, "The principle").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LaneUse {
    /// The epoch `general` counts in.
    pub general_epoch: u64,
    /// General-lane transactions sent in that epoch.
    pub general: u32,
    /// The minute `enters` counts in.
    pub enter_minute: u64,
    /// Lobbies entered in that minute.
    pub enters: u32,
    /// The ten-minute window `leaves` counts in.
    pub leave_window: u64,
    /// Lobbies left in that window.
    pub leaves: u32,
    /// The epoch `received` counts in.
    pub received_epoch: u64,
    /// Ordinary MINE that came into the account in that epoch, from anywhere. It does not count
    /// toward the account's allowance until the next epoch (`State::allowance_of`), so that
    /// MINE passed from account to account within an hour raises the allowance of one of them
    /// and not of each.
    pub received: Amount,
}

impl Account {
    /// Adds ordinary MINE that came in during `epoch`.
    pub(crate) fn receive(&mut self, epoch: u64, amount: Amount) {
        if self.lane.received_epoch != epoch {
            self.lane.received_epoch = epoch;
            self.lane.received = 0;
        }
        self.lane.received = self.lane.received.saturating_add(amount);
        self.mine = crate::num::add(self.mine, amount);
    }
}

/// An account.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Account {
    /// The number its next transaction must carry.
    pub nonce: u64,
    /// Ordinary MINE, mined MINE among it: a share is ordinary MINE the moment it lands, and can
    /// be played at a tournament or the casino, traded, sent or staked at once (GDD 9.1, "Mined
    /// MINE is ordinary MINE"; decision 150, which ends the raw kind of decision 67 and reverses
    /// grill decision G21 for mined MINE).
    pub mine: Amount,
    /// Bound MINE: a grant that can only become a buy-in at the lowest tier (GDD 9.3). Never
    /// ordinary: the casino, Trade, transfers and stakes refuse it.
    pub bound: Amount,
    /// The part of `mine` that landed from shares whose hour is not yet final: unchecked, so a
    /// failed check takes it back (decision 68; invariant 3). Never more than `mine`. A debit
    /// spends the checked part of `mine` first, and of this part only as much as the account may
    /// have in play unchecked (`in_play`).
    pub fresh: Amount,
    /// Unchecked MINE this account has spent (played, traded, sent or staked) and not yet had
    /// checked. Never more than `checked` (GDD 9.1, "an account may have in play, unchecked, no
    /// more MINE than it has had checked"; decision 75, which now holds wherever MINE is spent).
    pub in_play: Amount,
    /// All MINE of this account's shares whose hour's check has passed. Above zero, the account
    /// has passed a check, and its shares land as their minutes close (decision 71).
    pub checked: Amount,
    /// What a failed check could not take back. It is taken from the account's MINE as it
    /// arrives from a table and from its later shares (decision 68).
    pub debt: Amount,
    /// How many hours not yet final hold a provisional share of this account.
    pub open_shares: u32,
    /// Embers.
    pub embers: Amount,
    /// Rake credits. Not money: they cannot move, and they fade (GDD 9.7).
    pub credits: Amount,
    /// The chain day at which `credits` was last decayed or updated (D-505 lazy decay).
    pub credits_day: u64,
    /// Who invited this account, if it was made by an invitation.
    pub inviter: Option<AccountId>,
    /// The day the account was made.
    pub born_day: u64,
    /// Whether the faucet has made its first grant to this account.
    pub granted: bool,
    /// The day of its last daily light, plus one; zero if none.
    pub light_day: u64,
    /// Its standing instructions.
    pub instructions: Instructions,
    /// Its use of the allowances.
    pub lane: LaneUse,
    /// The last week (seven days, counted from genesis) in which it paid rake at a batched tier.
    pub play_week: u64,
    /// The weeks it did so often enough to count, as bits: bit 0 is `play_week`, bit 1 the week
    /// before, to bit 3 (GDD 9.5, "A kept newcomer"; `Params::newcomer_week_heats`).
    pub play_weeks: u8,
    /// Heats it finished at a batched tier in `play_week`.
    pub week_heats: u32,
    /// All the rake it has paid at batched tiers: its seat's equal part of each pool's rake.
    pub rake_paid: Amount,
    /// What it has been paid as a kept newcomer, in MINE at the price each payment was made at.
    pub newcomer_drawn: Amount,
    /// The day it first finished a heat at a public table or staked, plus one; zero if never.
    pub active_day: u64,
    /// All that the bot pool has won from this account: at each public table, its share of what
    /// the house seats won there, by its share of the other seats' losses.
    pub lost_to_pool: Amount,
    /// All that this account has won from the bot pool, by the same division of what the house
    /// seats lost.
    pub won_from_pool: Amount,
    /// What the bot pool has paid it back of its net loss (GDD 9.3, "Paid back to accounts that
    /// have lost net since they began").
    pub repaid: Amount,
    /// Trailing 30-day UTC mining activity mask: bit 0 is `mining_last_day`, bit `k` is `k` days before.
    pub mining_days_mask: u32,
    /// Last UTC day in which a verified mining epoch settled for this account (`day + 1`, 0 = never).
    pub mining_last_day: u64,
    /// Cumulative daily faucet refills received by this account (`faucet_lifetime_refill_cap`).
    pub faucet_refills_total: Amount,
    /// Cumulative verified table/venue losses recorded for faucet refill gating.
    pub verified_losses: Amount,
    /// Cumulative verified mining epochs passed (`faucet_pot_unlock_epochs`).
    pub checked_mining_epochs: u64,
    /// Remaining MINE in this account's 24-hour rolling daily mining allowance bucket (V4.2 R13).
    pub mining_allowance: Amount,
    /// Global minute index (`epoch * minutes + minute + 1`, `0` = uninitialized) of last bucket update.
    pub mining_allowance_min: u64,
}

impl Account {
    /// Returns the trailing 30-day UTC mining activity bitmask shifted to `day`.
    pub fn mining_days_at(&self, day: u64) -> u32 {
        if self.mining_last_day == 0 {
            return 0;
        }
        let last = self.mining_last_day - 1;
        let gone = day.saturating_sub(last);
        if gone >= 30 {
            0
        } else {
            (self.mining_days_mask << gone) & ((1u32 << 30) - 1)
        }
    }

    /// Records a finalized verified mining epoch on `day`.
    pub(crate) fn record_mined_day(&mut self, day: u64) {
        let mask = self.mining_days_at(day) | 1;
        self.mining_days_mask = mask;
        self.mining_last_day = day + 1;
    }
}

/// A stake (GDD 9.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Stake {
    /// MINE staked and earning.
    pub staked: Amount,
    /// MINE on its way out. It earns nothing.
    pub leaving: Amount,
    /// The day `leaving` is returned.
    pub leave_day: u64,
    /// The term in months: chosen in the window, or when staking after the crossing. Zero is none.
    pub months: u8,
    /// The day the lock ends. Zero until the crossing sets it.
    pub lock_end_day: u64,
}

/// A buy-in held in a lobby.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hold {
    /// Whose money it is.
    pub payee: Payee,
    /// The buy-in.
    pub amount: Amount,
    /// The part of it that was bound MINE, and returns as bound MINE if it is released. The
    /// rest was ordinary MINE, and returns as ordinary MINE.
    pub bound: Amount,
}

/// One seat of a seated table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seat {
    /// The key that sits there.
    pub key: AccountId,
    /// Whose money it is.
    pub payee: Payee,
    /// The part of the buy-in that was bound MINE.
    pub bound: Amount,
}

/// A seated table: its held pool, until the heat pays or the buy-ins go back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    /// The game played, kept to suspend it on a fault.
    pub game: GameId,
    /// Where its seats came from.
    pub lobby: Lobby,
    /// What play here earns.
    pub kind: TableKind,
    /// Each seat's buy-in.
    pub buy_in: Amount,
    /// The seats, in the table layer's order.
    pub seats: Vec<Seat>,
    /// The pool: the buy-ins held.
    pub pool: Amount,
    /// The time of the block that seated it.
    pub opened_ms: u64,
    /// Whether the buy-ins may go back in full: `false` for a game whose state can hold private
    /// information (poker), which resolves only through `SettlePot`.
    pub refundable: bool,
}

/// The house bank (GDD decision 144; `docs/build/HOUSE-API.md`): EDGE-1's house cash, its
/// payout queue, its open exposure, its daily earnings and the EDGE ledger's globals. Nothing
/// signs for it. `cash + paid + committed = allocation + won` always (`invariants.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct HouseBank {
    /// House cash: the bankroll, retained capital R included.
    pub cash: Amount,
    /// Retained capital R: the staker share of every close at which less than
    /// `house::MIN_SHARING` EDGE was eligible (the first day's, at least). It stays in house cash
    /// for good and is never paid to holders.
    pub retained: Amount,
    /// The genesis allocation it was given.
    pub allocation: Amount,
    /// All the stakes it has won.
    pub won: Amount,
    /// All the profit it has paid winners, at once or from the queue.
    pub paid: Amount,
    /// Profit owed to winners in the queue.
    pub queue_debt: Amount,
    /// The queue's next entry to pay.
    pub queue_head: u64,
    /// The number the next queue entry gets.
    pub queue_tail: u64,
    /// The maximum profit of every open book (A4).
    pub open_profit: Amount,
    /// The lowest number the next book may carry.
    pub next_round: u64,
    /// Stakes won since the last close.
    pub day_won: Amount,
    /// Profit won by players since the last close, queued or paid.
    pub day_lost: Amount,
    /// The last day closed, plus one; zero before the first close.
    pub closed: u64,
    /// Eligible EDGE: S, the units the reward index pays.
    pub supply: Amount,
    /// All EDGE issued, pending or eligible.
    pub issued: Amount,
    /// The reward index: MINE paid per unit of eligible EDGE since genesis, at 10^18.
    pub index: u128,
    /// The index division's exact remainder, in 10^-18 units of MINE: next close's carry in.
    pub carry: u128,
    /// MINE committed to holders by the index, in all.
    pub committed: Amount,
    /// MINE holders have claimed.
    pub claimed: Amount,
    /// Cumulative MINE burned from the holders' distributable share at daily closes (D-469 / MINE V2).
    pub burned: Amount,
    /// Cumulative MINE routed from daily closes to the D-495 50/50 fee router.
    pub routed: Amount,
    /// The casino games switched on: bit `i` is game `house::CASINO_FIRST + i`.
    pub games: u32,
    /// The hour `hour_profit` counts in.
    pub hour: u64,
    /// The maximum profit accepted at every table together in that hour: A2 summed across the
    /// casino (`docs/build/CASINO-SPEC.md`, Revision 3, "Limits").
    pub hour_profit: Amount,
    /// Bankruptcy-remote lifecycle state (`Active -> WindingDown -> Retired`; D-305).
    pub status: crate::vault::VaultStatus,
    /// Consecutive solvent daily closes (`equity >= floor && queue_debt == 0`, red-team Fix 7).
    pub solvent_streak_days: u64,
    /// Latest close day whose pending EDGE tranche has been activated into eligible supply.
    pub activated_through_day: u64,
    /// Papertrade Contract Set 2 auxiliary bucket parking incoming loss proceeds while
    /// `queue_debt > 0` until harvested FIFO oldest-first (`0` after harvest at block boundary).
    pub side_bucket: Amount,
    /// Block timestamp (ms) when `tracked_lp < 0` began; `None` whenever `tracked_lp >= 0`.
    pub insolvent_since_ms: Option<u64>,
    /// Ordinary MINE fees routed for `02 EDGE` on the current chain day (V4 Guard D).
    pub fees_today: Amount,
    /// Exponentially smoothed 7-day trailing daily ordinary fees for `02 EDGE` (V4 Guard D).
    pub trailing_daily_fees: Amount,
    /// Deterministic 7-day EMA of daily gross house wins (`day_won`), driving adaptive `k_min` (V4.2 R4).
    pub ema7_daily_gross_wins: Amount,
    /// Deterministic 30-day EMA of daily gross house wins (`day_won`), driving ratcheting `lp_target` (V4.2 R4).
    pub ema30_daily_gross_wins: Amount,
    /// Upward-only ratcheted `effective_lp_target` high-water mark (`100k..=5M MINE`, V4.2 R4).
    pub ratcheted_lp_target: Amount,
}

/// An open house book: the account's stake locked, and what the house may have to pay.
///
/// A round may stay open across calls (`docs/build/HOUSE-API.md`, "Rounds"): its worst case is
/// reserved at acceptance (`max_profit` over every path, `most_stake` the most its stake may
/// grow to by the player's later choices), each step credits C on what is then at risk, and
/// once any outcome exists (`decided`) nothing refunds it: it settles by its game's rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HouseRound {
    /// The account that bet. A book pays only it.
    pub account: AccountId,
    /// The game.
    pub game: GameId,
    /// The stake, locked principal: ordinary MINE, always. It grows only by the player's own
    /// raises (a double, a split), never past `most_stake`.
    pub stake: Amount,
    /// The most the stake may grow to, frozen at acceptance.
    pub most_stake: Amount,
    /// The most profit the book can win over every path, frozen at acceptance.
    pub max_profit: Amount,
    /// Its expected cost C so far in whole units: what acceptance and each step credited.
    pub cost: Amount,
    /// The rest of C, in 10^-18 of a unit.
    pub cost_frac: u128,
    /// The time of the block that accepted it.
    pub opened_ms: u64,
    /// Whether any outcome of it exists: from then on it is never returned whole.
    pub decided: bool,
    /// The shared round it is a book of, if any: its exposure is the shared round's.
    pub shared: Option<u64>,
    /// Whether one of its bets returns more than 100 times its stake (A1 at 0.5%).
    pub long: bool,
    /// What it pays its game's jackpot pool, locked beside the stake until it settles: zero at
    /// a game with no pool. Not the house's: it earns no EDGE and is no part of the stake.
    pub feed: Amount,
    /// The hand it joined, by the number of the hand's first book: none for a book that opened
    /// its hand or is no part of one.
    pub hand: Option<u64>,
}

/// A round that many books join, everyone watching one outcome (`docs/build/HOUSE-API.md`,
/// "Shared rounds"): the books are one exposure for A1 and A3.
///
/// The kernel works the exposure out itself from the books it accepted, never from a figure
/// the house layer worked out before the block's verdicts were known: each book brings what it
/// returns on each outcome of the game's one draw, and a refused book never counts
/// (CASINO-GRILL finding 6).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SharedRound {
    /// The game.
    pub game: GameId,
    /// The most profit all its books together can win over every outcome, as A1 to A4 count it:
    /// the most, over the books as each joined, of `returns[o] - staked` at the worst outcome
    /// `o`. It never shrinks while books join.
    pub exposure: Amount,
    /// Its open books.
    pub books: u32,
    /// Whether any of its books holds a bet above 100 times.
    pub long: bool,
    /// Stakes its settled books lost to the house.
    pub won: Amount,
    /// Profit its settled books won from the house.
    pub lost: Amount,
    /// All its accepted books staked.
    pub staked: Amount,
    /// What all its accepted books return on each outcome of the draw, their stakes included,
    /// in the game's order of outcomes.
    pub returns: Vec<Amount>,
    /// Its books settled so far. Once one has, no book joins it. No book of it is ever given
    /// back alone: the round goes back whole or not at all, so `staked` and `returns` are
    /// always exactly its open and settled books' (CASINO-GRILL finding 10).
    pub settled: u32,
    /// The latest hour in which a book joined.
    pub hour: u64,
    /// The part of this round's exposure counted toward A2 in `hour`.
    pub hour_profit: Amount,
}

impl SharedRound {
    /// The most its books return together, net of what they staked, over every outcome.
    pub fn worst(&self) -> Amount {
        self.returns
            .iter()
            .map(|r| r.saturating_sub(self.staked))
            .max()
            .unwrap_or(0)
    }
}

/// A winner's unpaid profit, waiting in the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Queued {
    /// The winner.
    pub account: AccountId,
    /// What is still owed.
    pub owed: Amount,
    /// The book.
    pub round: u64,
}

/// A table's open exposure (A2, A3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Exposure {
    /// The maximum profit of its open books.
    pub open: Amount,
    /// The hour `hour_profit` counts in.
    pub hour: u64,
    /// The maximum profit of the books accepted at it in that hour.
    pub hour_profit: Amount,
}

/// An account's EDGE (GDD decision 144; EDGE-1 sections 3.1, 3.2, 3.10). Units finalized on
/// day f join the eligible supply at the close of day f + 1. Pending units are never transferable;
/// eligible units may move into/out of dormant spot-pool custody (`spot.rs`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EdgeAccount {
    /// Units issued and not yet eligible, by the day they were finalized.
    pub pending: Vec<(u64, Amount)>,
    /// Eligible units.
    pub eligible: Amount,
    /// The sub-unit remainder of its credit, in 10^-18 of a unit.
    pub frac: u128,
    /// The index at its last settlement.
    pub checkpoint: u128,
    /// MINE accrued and not yet claimed, in whole units.
    pub accrued: Amount,
    /// The sub-unit remainder of its accrual, in 10^-18 of a unit: holder dust.
    pub accrued_frac: u128,
    /// MINE it has claimed.
    pub claimed: Amount,
    /// Chain day (`State::day`) for which `minted_today` counts (`daily_fee_mint_cap_per_account`).
    pub minted_day: u64,
    /// EDGE units issued to this account on `minted_day` (`P1-1` daily velocity cap).
    pub minted_today: Amount,
}

/// What a game's jackpot pool does when its game ends (its flag turned off and no book of it
/// open): never anything that pays the house or the team (`docs/build/CASINO-SPEC.md`,
/// Revision 4, "Jackpot pools").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolEnd {
    /// A final must-hit draw among its last players: the whole pool and its reserve to one of
    /// the last `jackpot::LAST` books that fed it, each in proportion to what it fed.
    Draw,
    /// The whole pool and its reserve go into another game's pool's reserve.
    Roll(GameId),
}

/// A jackpot pool's terms, from its game's rules module, fixed for the pool's whole life
/// (`docs/build/HOUSE-API.md`, "Jackpot pools").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolTerms {
    /// The feed φ: what each bet pays on top of its stake, in 1/10,000 of the stake. It is not
    /// house income and carries no expected cost: all of it returns to players through the pool.
    pub feed_bps: u16,
    /// Of each feed, the part that goes to the reserve that starts the next pool, in 1/10,000.
    pub reserve_bps: u16,
    /// M, the must-hit ceiling: the pool is certain to be won before it passes it.
    pub ceiling: Amount,
    /// S, the most a new pool starts at, from the reserve; below `ceiling`.
    pub start: Amount,
    /// What happens to it when its game ends.
    pub end: PoolEnd,
}

/// A game's jackpot pool: a rule-bound account apart from the house. Not house cash, not
/// equity, capacity, a tier or a close; nothing signs for it. A book that feeds it wins it with
/// chance `delta / (ceiling - balance)` (certainly once `delta` reaches the gap), `delta` the
/// part of its feed that goes to the pool. `balance + reserve + won + ended = fed + rolled_in`
/// always (`invariants.rs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JackpotPool {
    /// Its terms.
    pub terms: PoolTerms,
    /// P, the pool on show: what a win pays now, with the winning book's own feed.
    pub balance: Amount,
    /// The reserve: what starts the next pool when this one falls.
    pub reserve: Amount,
    /// All the feed it has taken in.
    pub fed: Amount,
    /// All it has taken in from other pools that ended.
    pub rolled_in: Amount,
    /// All it has paid winners.
    pub won: Amount,
    /// All it paid out or rolled on when its game ended.
    pub ended: Amount,
    /// How many times it was won.
    pub wins: u64,
    /// The last books that fed it, oldest first, as (account, what each fed the pool on show):
    /// those an end by `PoolEnd::Draw` is drawn among, at most `jackpot::LAST`.
    pub last: Vec<(AccountId, Amount)>,
}

/// An account's casino day: its result against the house and the expected cost it paid since
/// the last daily close, and what the Hearth paid it for the day, by take or by share of the
/// light left (`docs/build/HOUSE-API.md`, "The social layer"). A tally whose `day` is not the
/// chain's day counts as all zero: every tally clears at each close, with nothing written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DayTally {
    /// The day it counts in.
    pub day: u64,
    /// Stakes of its books settled that day (feeds not included: they are not the house's).
    pub staked: Amount,
    /// What those books returned, the stake included, paid or queued (jackpots not included).
    pub returned: Amount,
    /// The expected cost C of those books, whole units: the EDGE they earned.
    pub cost: Amount,
    /// The rest of it, in 10^-18 of a unit.
    pub cost_frac: u128,
    /// What the Hearth paid it for that day: its takes, and its shares of the light left at the
    /// day's close — `due` is the one bound over both.
    pub taken: Amount,
}

/// The Hearth (`docs/build/HOUSE-API.md`, "The Hearth"): a rule-bound account any account may
/// give ordinary MINE to, and from which an account that is down on the day may take at most the
/// expected cost it paid that day. Nothing signs for it, and nothing but a take leaves it.
/// `left` is the light left for the day's close (`hearth::share`): gifts that wait for the dawn
/// and are shared over the accounts whose day was truly against them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Hearth {
    /// What it holds.
    pub balance: Amount,
    /// All that was given to it.
    pub given: Amount,
    /// All that was taken from it.
    pub taken: Amount,
    /// How many gifts it was given.
    pub gifts: u64,
    /// How many takes it paid.
    pub takes: u64,
    /// Light left for the closes, waiting to be shared.
    pub left: Amount,
    /// All the light ever left for the closes.
    pub left_given: Amount,
    /// All the light the closes have paid out.
    pub left_paid: Amount,
}

/// A session key or a mandate: a key that may only buy in, with a budget set aside for it
/// (GDD 10.7, invariant 9; 11A, "Mandates").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    /// Whose money it is.
    pub owner: AccountId,
    /// What is left of the budget, held by the kernel.
    pub escrow: Amount,
    /// What the owner put in.
    pub funded: Amount,
    /// The epoch after which the key can no longer buy in.
    pub expires_epoch: u64,
    /// Zero for a session key, whose winnings go straight to the owner. Above zero it is a mandate:
    /// winnings return to the escrow, and at the end the agent takes these basis points of any net gain.
    pub agent_bps: u16,
    /// Buy-ins of this key still held in a lobby or at a table.
    pub open: u32,
}

/// A swap that waits for a price (GDD 9.8, 9.12). Its funds are held here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// The asset sold.
    pub sell: Asset,
    /// The amount held.
    pub amount: Amount,
    /// The least it will accept for the whole amount.
    pub min_out: Amount,
    /// Whether MINE it buys is then staked.
    pub then_stake: bool,
    /// Its place in the index: the price it names, in MINE for one Ember.
    pub price_key: Amount,
}

/// Whose order a swap in the block's batch is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderOwner {
    /// An account's swap, with its funds held in the batch.
    Account(AccountId),
    /// An account's waiting swap, whose funds stay in `State::waiting` unless it clears.
    Waiting(AccountId),
    /// The bank's hourly trade.
    Bank,
}

/// One swap in the block's batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Order {
    /// Whose it is.
    pub owner: OrderOwner,
    /// The asset sold.
    pub sell: Asset,
    /// The amount sold, before the fee.
    pub amount: Amount,
    /// The least accepted in return.
    pub min_out: Amount,
    /// Whether MINE bought is then staked.
    pub then_stake: bool,
}

/// The Ember's pool (GDD 9.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pool {
    /// Its Embers.
    pub embers: Amount,
    /// Its MINE.
    pub mine: Amount,
}

/// The bank (GDD 9.5, "The rule, in eight lines").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bank {
    /// Its Embers.
    pub embers: Amount,
    /// MINE it has bought.
    pub mine: Amount,
    /// Its mood: busy, or calm.
    pub busy: bool,
    /// The epoch of the last beacon it traded on, plus one; zero if none.
    pub traded_epoch: u64,
}

/// An account's shares of the forward (GDD 9.5; `forward.rs`). After any trade it holds shares
/// of one side only: a Buy share and a Sell share together are a set, and are paid back at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    /// The contract the shares are of.
    pub contract: u32,
    /// Buy shares, in units of notional.
    pub buy: Amount,
    /// Sell shares.
    pub sell: Amount,
    /// The MINE of a set when this position was last paid. Where the contract's set is smaller,
    /// the floor has stepped since and each Buy share is owed the difference.
    pub set: Amount,
}

/// A contract that has settled and still has positions to pay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settled {
    /// The settlement price `S`: the plain mean of the contract's last daily prices.
    pub price: Amount,
    /// The floor it settled with.
    pub floor: Amount,
    /// The MINE of a set at settlement.
    pub set: Amount,
    /// Buy shares of accounts not yet paid.
    pub buy: Amount,
    /// Sell shares of accounts not yet paid.
    pub sell: Amount,
    /// What those Buy shares are still owed for steps of the floor.
    pub owed: Amount,
    /// The MINE held for them: at least what they will be paid. What is left when the last is
    /// paid goes to the maker.
    pub pot: Amount,
}

/// The forward's bank (GDD 9.5, "The bank"): a kernel account with no key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct FwdBank {
    /// Its MINE.
    pub mine: Amount,
    /// Buy shares it holds. It never holds both sides after a trade.
    pub buy: Amount,
    /// Sell shares it holds.
    pub sell: Amount,
    /// Its mood: busy, or calm.
    pub busy: bool,
    /// The height of its last trade; zero if none.
    pub traded: u64,
}

/// An open house-backed NDF obligation (`docs/build/BANKRUPTCY-REMOTE.md`; D-305): the trader's
/// isolated margin is locked in escrow, and `max_profit` is reserved up front against the NDF
/// house vault's capacity. At settlement the player's own margin returns first; only profit above
/// margin draws on NDF house backing or queues FIFO.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FwdObligation {
    /// The trader who posted the margin.
    pub account: AccountId,
    /// Direction of the position.
    pub side: crate::types::Side,
    /// Contract number the obligation opened under.
    pub contract: u32,
    /// Principal locked in escrow (always returned first up to `returned.min(margin)`).
    pub margin: Amount,
    /// Worst-case profit above `margin`, frozen and reserved at open.
    pub max_profit: Amount,
    /// Block timestamp when the obligation opened.
    pub opened_ms: u64,
}

/// The forward on MINE's launch price: the open contract, its pot, the maker's pool and the
/// day's sums (GDD 9.5; `forward.rs`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Forward {
    /// The number of the contract listed last, from one. Zero: the chain has no forward.
    pub contract: u32,
    /// Whether that contract is open: listed and not yet settled.
    pub open: bool,
    /// The forward's day it was listed on.
    pub opened_day: u64,
    /// The forward's day of the last block.
    pub day: u64,
    /// The floor, in 10^-12 USDC for one MINE.
    pub floor: Amount,
    /// The MINE of one unit of notional's set: `SCALE / floor`.
    pub set: Amount,
    /// Sets outstanding: every set has exactly one Buy share and one Sell share.
    pub sets: Amount,
    /// The MINE held for the open contract: `sets * set + owed`.
    pub pot: Amount,
    /// What accounts' Buy shares are owed for steps of the floor and have not yet been paid.
    pub owed: Amount,
    /// Buy shares held by accounts.
    pub held_buy: Amount,
    /// Sell shares held by accounts.
    pub held_sell: Amount,
    /// The maker's pool: its Buy shares.
    pub pool_buy: Amount,
    /// The maker's pool: its Sell shares.
    pub pool_sell: Amount,
    /// Buy shares the maker holds outside the pool.
    pub kept_buy: Amount,
    /// Sell shares the maker holds outside the pool.
    pub kept_sell: Amount,
    /// The MINE the maker has put into sets for the pool as it stands: what the depth schedule
    /// counts.
    pub pool_in: Amount,
    /// Whether the depth has been doubled for the contract's last days.
    pub doubled: bool,
    /// Whether the first contract's clock has begun (`ForwardParams::open_ms`).
    pub started: bool,
    /// The price the contract was listed at: twice its first floor. It stands for the last
    /// closed day's price until the contract's first day has closed.
    pub listed: Amount,
    /// MINE the depth schedule has asked for and the maker has not yet put into the pool. It is
    /// added a slice a block, while the pool shows a price near the last closed day's.
    pub depth_due: Amount,
    /// The most one block adds of it.
    pub depth_slice: Amount,
    /// Daily closes, one after another, at which the mean of a full window stood at the step's
    /// threshold.
    pub step_days: u32,
    /// Whether a step of the floor is due: it is carried out in the first block where the pool
    /// shows a price near the last closed day's.
    pub step_due: bool,
    /// How many times the floor has stepped in this contract.
    pub steps: u32,
    /// The maker's MINE outside the pot (ring-fenced NDF house vault liquid backing).
    pub maker: Amount,
    /// The bank.
    pub bank: FwdBank,
    /// Today's notional traded with the pool, in units.
    pub day_units: Amount,
    /// Today's MINE notional: what the notional traded cost in MINE at each trade's price.
    pub day_mine: Amount,
    /// Cumulative intraday MINE-volume-weighted price sum low 128 bits (`sum(sample * mine)`, V4.2 R17).
    pub day_twap_sum: u128,
    /// Cumulative intraday MINE-volume-weighted price sum high 128 bits (V4.2 R17).
    pub day_twap_sum_hi: u128,
    /// Cumulative intraday MINE volume weight (`sum(mine)`) for volume-weighted NDF fixing (V4.2 R17).
    pub day_twap_weight: Amount,
    /// Count of intraday spot price samples accumulated in `day_twap_sum`.
    pub day_twap_count: u64,
    /// The contract's last daily prices, oldest first; at most `ForwardParams::window_days`.
    pub prices: Vec<Amount>,
    /// The settlement price of the contract before this one; zero if none.
    pub last_price: Amount,
    /// That contract's floor at settlement.
    pub last_floor: Amount,
    /// The MINE of its set at settlement.
    pub last_set: Amount,
    /// Bankruptcy-remote NDF house lifecycle status (`Active -> WindingDown -> Retired`).
    pub vault_status: crate::vault::VaultStatus,
    /// Initial maker allocation plus any voluntary external `FwdFund` grants.
    pub vault_allocation: Amount,
    /// Cumulative house income credited to the NDF vault (fees, forfeited margin, bank drain at end).
    pub vault_income: Amount,
    /// Cumulative profit paid to winning NDF house obligations (immediately or via FIFO queue).
    pub vault_paid: Amount,
    /// Cumulative surplus distributed or swept out of `maker` after the queue was clear.
    pub vault_distributed: Amount,
    /// Cumulative MINE moved from `maker` into `pot` (`deepen`).
    pub maker_to_pot: Amount,
    /// Cumulative MINE returned from `pot` to `maker` (`maker_pairs`, `step_floor`, `settle`, dust).
    pub maker_from_pot: Amount,
    /// Total unpaid profit waiting in `State::fwd_queue` (liability, not cash).
    pub queue_debt: Amount,
    /// Oldest live entry in `State::fwd_queue`.
    pub queue_head: u64,
    /// Next entry number to assign in `State::fwd_queue`.
    pub queue_tail: u64,
    /// Worst-case profit reserved up front across open `State::fwd_obligations`.
    pub open_profit: Amount,
    /// Next obligation number in `State::fwd_obligations`.
    pub next_obligation: u64,
}

/// What exists and what was destroyed. The supply invariant is stated on these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Supply {
    /// MINE created in the Ember's pool at the first block.
    pub genesis: Amount,
    /// MINE mined by work so far: shares whose hour's check has passed.
    pub mined: Amount,
    /// MINE credited to the treasury so far. Always equal to `mined`.
    pub treasury_credit: Amount,
    /// Provisional MINE: shares that have landed and whose hour is not yet final (decision 68).
    pub unchecked: Amount,
    /// MINE of voided shares that could not be taken back and is owed by the accounts that
    /// claimed it. It came out of its minute's fixed pool, so it adds nothing to the schedule.
    pub owed: Amount,
    /// MINE burned so far.
    pub burned: Amount,
    /// Embers that existed at the first block.
    pub embers: Amount,
    /// Embers destroyed so far, all of them at the last batch.
    pub embers_destroyed: Amount,
}

/// One account's shares in an hour that is not yet final (GDD 9.1, "Crediting").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Share {
    /// The minutes of the hour it was credited for.
    pub minutes: u8,
    /// What landed in the account as provisional MINE.
    pub landed: Amount,
    /// What waits for the hour's check without having landed: the shares of an account that has
    /// not yet passed a check (decision 71), and of a fleet account.
    pub waiting: Amount,
    /// What was kept back from these shares against the account's debt.
    pub withheld: Amount,
    /// What of these shares the account's first check counted as checked (`Account::checked`):
    /// the proven minute's share, though it may have landed two minutes. The hour's check counts
    /// the rest, so nothing is counted twice.
    pub first: Amount,
    /// The share of the first minute of the hour credited while the account had never passed a
    /// check, and so waited (decision 71). A first check proves the first minute an account
    /// claimed (decision 138), and counts exactly this, of the earliest such hour, as checked.
    pub earliest: Amount,
}

/// Where mining stands.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Mining {
    /// The first epoch not yet made final.
    pub next_epoch: u64,
    /// The minutes that have landed of each epoch not yet final, as (epoch, bits), in order.
    pub landed: Vec<(u64, u64)>,
    /// Shares that wait for their check without having landed, in all.
    pub pending: Amount,
    /// Consecutive mined days in which the fleet's share of the day's valid shares was under its
    /// line (`Params::fleet_stop_bps`). Evaluated once per day in `day::roll` so shorter mining
    /// epochs never suppress retirement (D-303).
    pub fleet_low_days: u32,
    /// Valid mining shares finalized today across all accounts, for the daily fleet-stop check.
    pub shares_today: u64,
    /// Valid mining shares finalized today by the fleet's named accounts.
    pub fleet_shares_today: u64,
    /// Whether the fleet has stopped for good.
    pub fleet_stopped: bool,
}

/// What the prologue has opened (GDD 9.2). Each latch is set by rule and never unset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Opened {
    /// The faucet.
    pub faucet: bool,
    /// The day tables opened, plus one; zero while they are closed.
    pub tables_day: u64,
    /// Staking, and with it the day's payment.
    pub staking: bool,
}

/// The day's counters for the faucet and the bots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DayBudgets {
    /// First grants made today.
    pub first_grants: u32,
    /// Daily lights made today.
    pub lights: u32,
    /// What the bots bought in for today.
    pub bots_spent: Amount,
    /// What the bots were paid or had returned today.
    pub bots_back: Amount,
}

/// What stakers are owed, and what the day's Embers are measured on. "Today" gathers; "closed" is
/// the day that ended and waits for its payment.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Revenue {
    /// MINE taken in today for stakers: 0.5% of table pools, and swap fees paid in MINE.
    pub mine_today: Amount,
    /// Embers taken in today: swap fees paid in Embers.
    pub embers_today: Amount,
    /// MINE of closed days not yet paid.
    pub mine_closed: Amount,
    /// Embers of closed days not yet paid.
    pub embers_closed: Amount,
    /// The pool's MINE, summed over today's milliseconds: the numerator of the day's average price.
    pub price_mine_today: Amount,
    /// The pool's Embers, summed over today's milliseconds: its denominator.
    pub price_embers_today: Amount,
    /// The numerator for closed days.
    pub price_mine_closed: Amount,
    /// The denominator for closed days.
    pub price_embers_closed: Amount,
    /// What each account bought in for, in heats it finished today at public tables: who played
    /// today, for the rule that pays the bot pool's excess to players (GDD 9.3; decision 69).
    pub played_today: Map<AccountId, Amount>,
    /// The same for closed days not yet paid.
    pub played_closed: Map<AccountId, Amount>,
    /// Whether a closed day waits for its payment.
    pub pending: bool,
    /// The epoch at which it is paid, plus one, once a beacon has drawn it; zero until then.
    pub pay_epoch: u64,
}

/// Where the ladder of tiers stands (GDD 9.3, "The ladder of tiers moves by formula"; 10.7,
/// invariant 16). It moves only down, only by a power of ten, and only by the formula.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Ladder {
    /// How many times it has moved down: every buy-in is its opening value over ten to this power.
    pub moves: u8,
    /// The day the period being measured began.
    pub since_day: u64,
    /// The share one account was credited for a minute, summed over the period's mined minutes.
    pub share_sum: Amount,
    /// The mined minutes of the period.
    pub minutes: u64,
}

/// The initial kernel rules version active at genesis (`docs/build/UPGRADES.md`).
pub const INITIAL_RULES_VERSION: u32 = 1;
/// The highest kernel rules version this binary knows how to execute.
pub const MAX_SUPPORTED_RULES_VERSION: u32 = 2;
/// The current state schema version encoded in the globals leaf and snapshot header.
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

/// The state schema each rules version writes, for every version this binary knows. A version
/// that adds a field or a leaf adds a row with the next schema, and a migration hook in
/// `mine_node::snapshot::MIGRATIONS` that reads the schema before it.
pub const RULES_SCHEMAS: &[(u32, u32)] = &[(1, 1), (2, 1)];

/// The schema rules version `rules_version` writes, if this binary knows it.
pub fn schema_of(rules_version: u32) -> Option<u32> {
    RULES_SCHEMAS
        .iter()
        .find(|(v, _)| *v == rules_version)
        .map(|(_, schema)| *schema)
}

/// Minimum elapsed chain time between admin quorum and action.
pub const ADMIN_DELAY_MS: u64 = 86_400_000;
/// Minimum elapsed chain time for a regular rules upgrade.
pub const RULES_NOTICE_MS: u64 = 7 * ADMIN_DELAY_MS;

/// A scheduled height-gated kernel rules upgrade (`docs/build/UPGRADES.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingUpgrade {
    /// The rules version that becomes active at `height`.
    pub rules_version: u32,
    /// The exact block height at which `rules_version` activates.
    pub height: u64,
    /// The parent block's timestamp must reach this time before activation.
    pub not_before_ms: u64,
}

impl PendingUpgrade {
    /// Both gates must hold before the next block uses the new rules.
    pub fn due(self, next_height: u64, parent_time_ms: u64) -> bool {
        next_height >= self.height && parent_time_ms >= self.not_before_ms
    }
}

/// A change of a parameter that has been announced and waits for its epoch (GDD 10.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Notice {
    /// What changes.
    pub change: crate::input::Change,
    /// The epoch from which it holds.
    pub epoch: u64,
}

/// How incubation ends (GDD 9.5, 9.6, 9.10).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Ending {
    /// The epoch of an announced Big Bang, plus one; zero if none was announced.
    pub announced: u64,
    /// Whether the last batch has run. After it no Ember exists.
    pub done: bool,
    /// The day locks began to count down: the day of the last batch.
    pub crossing_day: u64,
}

/// Ten to the power of the ladder's moves. A move is made only while it divides every buy-in
/// exactly, so this never passes the lowest opening buy-in. Public so that a light client works
/// out a buy-in as the ladder stands from a proven ladder (`State::buy_in`).
pub fn ladder_divisor(moves: u8) -> Amount {
    let mut d: Amount = 1;
    let mut i = 0;
    while i < moves && i < 38 {
        d *= 10;
        i += 1;
    }
    d
}

/// Maximum number of historical close index snapshots retained in `house_closes` and per-pool
/// `biz_closes` (D-505 state-bloat cap).
pub const MAX_CLOSES_RETAINED: u64 = 60;

/// Retention window for `biz_receipts` idempotency entries: 24 hours at 200ms blocks (D-505).
pub const RECEIPT_RETENTION_BLOCKS: u64 = 432_000;

/// Refundable storage deposit rate per byte for optional non-account state objects (0.005 MINE/byte, D-505).
pub const RSD_PER_BYTE: Amount = crate::params::MINE / 200;

/// Minimum refundable storage deposit for an optional state object (0.25 MINE, D-505).
/// Base accounts (`ka`) take 0 deposit and 0 rent.
pub const RSD_MIN_DEPOSIT: Amount = crate::params::MINE / 4;

/// Default TTL before an optional object becomes eligible for permissionless keeper sweep
/// (30 days at 200ms blocks, D-505).
pub const RSD_TTL_BLOCKS: u64 = 12_960_000;

/// Keeper sweep bounty in basis points (10% of deposit to keeper, 90% refunded to owner, D-505).
pub const KEEPER_BOUNTY_BPS: u32 = 1_000;

/// Soft budget cap on consensus state operations per block (D-505).
pub const MAX_BLOCK_STATE_OPS: usize = 4_096;

/// Storage deposit object kind: resting spot limit order (`spot_limits`).
pub const RSD_KIND_SPOT_LIMIT: u8 = 1;
/// Storage deposit object kind: resting Ember/MINE waiting swap (`waiting`).
pub const RSD_KIND_WAITING: u8 = 2;
/// Storage deposit object kind: delegated session/mandate escrow (`sessions`).
pub const RSD_KIND_SESSION: u8 = 3;
/// Storage deposit object kind: pending custody proposal (`custody`).
pub const RSD_KIND_CUSTODY_PROPOSAL: u8 = 4;
/// Storage deposit object kind: expired loss-claim airdrop nullifier cleanup (`loss_claim`).
pub const RSD_KIND_LOSS_CLAIM: u8 = 5;

/// Bridge issuer mode for external bridged assets (inert at genesis, D-505).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum BridgeIssuerMode {
    /// Bridge is disabled (genesis default).
    #[default]
    Disabled = 0,
    /// Canonical L1 vault custody mode.
    CanonicalVault = 1,
    /// Native CCTP burn/mint mode.
    NativeCctp = 2,
}

/// Global bridge rate-limit and supply accounting state (leaf `kX`, inert at genesis, D-505).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgeState {
    /// Active issuer mode (`Disabled` at genesis).
    pub issuer_mode: BridgeIssuerMode,
    /// Emergency pause flag (`true` at genesis).
    pub paused: bool,
    /// Hard ceiling on cumulative minted supply.
    pub mint_cap: Amount,
    /// Maximum bridged inflow per hour.
    pub hourly_in_cap: Amount,
    /// Maximum bridged outflow per hour.
    pub hourly_out_cap: Amount,
    /// Maximum bridged outflow per day.
    pub daily_out_cap: Amount,
    /// Cumulative bridged supply minted on-chain.
    pub total_minted: Amount,
    /// Cumulative bridged supply burned for L1 withdrawal.
    pub total_burned: Amount,
    /// Bridged inflow counted in `last_hour`.
    pub hour_in: Amount,
    /// Bridged outflow counted in `last_hour`.
    pub hour_out: Amount,
    /// Bridged outflow counted in `last_day`.
    pub day_out: Amount,
    /// Hour index for `hour_in` and `hour_out`.
    pub last_hour: u64,
    /// Day index for `day_out`.
    pub last_day: u64,
}

impl Default for BridgeState {
    fn default() -> Self {
        Self {
            issuer_mode: BridgeIssuerMode::Disabled,
            paused: true,
            mint_cap: 0,
            hourly_in_cap: 0,
            hourly_out_cap: 0,
            daily_out_cap: 0,
            total_minted: 0,
            total_burned: 0,
            hour_in: 0,
            hour_out: 0,
            day_out: 0,
            last_hour: 0,
            last_day: 0,
        }
    }
}

/// Validator economic bond state (leaf `kY`, empty at genesis with `min_bond = 0`, D-505).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ValidatorBond {
    /// Native MINE bonded by the validator.
    pub mine_bond: Amount,
    /// Commitment to an L1 bond position.
    pub l1_bond_commitment: [u8; 32],
    /// Block height until which the validator is jailed (zero when not jailed).
    pub jailed_until: u64,
}

/// External oracle price feed state (leaf `kF`, empty at genesis, D-505).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OracleFeedState {
    /// Latest reported feed price.
    pub price: Amount,
    /// Confidence interval half-width.
    pub conf: Amount,
    /// Publication timestamp in milliseconds.
    pub publish_time_ms: u64,
    /// Whether the feed is marked degraded.
    pub degraded: bool,
}

/// Refundable storage deposit record for an optional state object with a 30-day TTL (D-505).
/// Base accounts (`ka`) take 0 deposit and 0 rent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StorageDeposit {
    /// Owner who posted the deposit and receives the 90% refund on expiry sweep (100% on manual cancel).
    pub owner: AccountId,
    /// Locked MINE deposit amount (accounted in `invariants::total_mine`).
    pub deposit: Amount,
    /// Block height at or after which any keeper may sweep the expired object for a 10% bounty.
    pub expires_height: u64,
}

/// Duration of the D-437 Season 1 linear points release schedule in calendar days (`365`).
pub const SEASON1_RELEASE_DAYS: u64 = 365;

/// Milliseconds per calendar day (`86,400,000`) for the D-437 Season 1 linear release schedule.
pub const SEASON1_DAY_MS: u64 = 86_400_000;

/// Configuration and progress counters for the D-437 Hyperliquid-only bitset loss-claim airdrop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LossClaimConfig {
    /// SHA-256 Merkle root committing to `(index, account, amount)` leaves.
    pub merkle_root: [u8; 32],
    /// Hard cap on cumulative MINE distributed by this airdrop.
    pub pool_cap: Amount,
    /// Cumulative MINE claimed so far.
    pub claimed_total: Amount,
    /// Last block height (inclusive) at which claims are accepted.
    pub expires_height: u64,
    /// Snapshot cutoff timestamp in ms (`0` disables, otherwise must be `<= params.genesis_ms`).
    pub snapshot_cutoff_ms: u64,
    /// Maximum loss-claim payout rate in bps (`<= params.loss_claim_max_rate_bps` when active).
    pub max_rate_bps: u16,
    /// Maximum volume-to-loss ratio permitted (`<= params.loss_claim_max_vlr` when active).
    pub max_vlr: u16,
    /// Share of approved claim locked into 60m VE MINE (`0` defers to `params.loss_claim_ve_lock_bps`).
    pub ve_lock_bps: u16,
}

/// On-chain configuration and cumulative release progress for the D-437 Season 1 1-year linear
/// points-farming pool (`10%` = `100,000,000 MINE` in `RuleAccount::Season1Points`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Season1PointsState {
    /// SHA-256 Merkle root committing to `(index, account, amount)` claim leaves.
    pub merkle_root: [u8; 32],
    /// Monotonically rising distribution epoch (`>= 1` once installed).
    pub current_epoch: u32,
    /// Mainnet launch timestamp (ms) when linear 365-day release begins (`>= params.genesis_ms`).
    pub launch_ms: u64,
    /// Hard cap on cumulative MINE distributed by Season 1 points (`<= params.season1_points_mine`).
    pub pool_cap: Amount,
    /// Cumulative MINE claimed so far across all Season 1 epochs.
    pub claimed_total: Amount,
    /// Optional last block height (inclusive) for claims (`0` = no expiry; stays locked in `Season1Points`).
    pub expires_height: u64,
}

/// Computes the required refundable storage deposit for an optional object of `bytes` size.
pub fn rsd_amount(bytes: usize) -> Amount {
    (bytes as Amount)
        .saturating_mul(RSD_PER_BYTE)
        .max(RSD_MIN_DEPOSIT)
}

/// Canonical RSD key encoding for a resting spot limit order.
pub fn rsd_spot_limit_key(asset: crate::types::SpotAsset, owner: AccountId) -> Vec<u8> {
    let mut out = Vec::with_capacity(37);
    match asset {
        crate::types::SpotAsset::Edge => out.push(0),
        crate::types::SpotAsset::Biz(b) => {
            out.push(1);
            out.extend_from_slice(&b.0.to_be_bytes());
        }
    }
    out.extend_from_slice(&owner.0);
    out
}

/// Canonical RSD key encoding for a resting waiting swap.
pub fn rsd_waiting_key(owner: AccountId) -> Vec<u8> {
    owner.0.to_vec()
}

/// Canonical RSD key encoding for a delegated session or mandate.
pub fn rsd_session_key(key: AccountId) -> Vec<u8> {
    key.0.to_vec()
}

/// Canonical RSD key encoding for a pending custody proposal slot.
pub fn rsd_custody_proposal_key(account: AccountId, slot: crate::custody::Slot) -> Vec<u8> {
    let mut out = Vec::with_capacity(33);
    out.extend_from_slice(&account.0);
    out.push(slot as u8);
    out
}

/// Computes `credit_keep_ppb^days` at `10^9` scale in `O(log days)` integer multiplications.
pub(crate) fn credit_keep_factor(keep_ppb: u64, days: u64) -> Amount {
    const SCALE: Amount = 1_000_000_000;
    if days == 0 || keep_ppb >= 1_000_000_000 {
        return SCALE;
    }
    if keep_ppb == 0 {
        return 0;
    }
    let mut exp = days.min(36_500);
    let mut result: Amount = SCALE;
    let mut base: Amount = Amount::from(keep_ppb);
    while exp > 0 {
        if exp & 1 == 1 {
            result = result * base / SCALE;
        }
        exp >>= 1;
        if exp > 0 {
            base = base * base / SCALE;
        }
    }
    result
}

/// The whole state of the kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// The parameters of genesis.
    pub params: Params,
    /// The height of the last block applied. Genesis is zero.
    pub height: u64,
    /// The time of the last block applied.
    pub time_ms: u64,
    /// The mining epoch of that time.
    pub epoch: u64,
    /// The day of that epoch.
    pub day: u64,
    /// What exists.
    pub supply: Supply,
    /// Accounts with keys.
    pub accounts: Map<AccountId, Account>,
    /// Native MINE custody rules and pending proposals, by account.
    pub custody: Map<AccountId, crate::custody::Custody>,
    /// Genesis investor, team and treasury custody addresses.
    pub custody_beneficiaries: [Option<AccountId>; 3],
    /// Mining shares of hours not yet final, by epoch and account.
    pub shares: Map<(u64, AccountId), Share>,
    /// The balances of the rule-bound accounts, by `RuleAccount::index`.
    pub rule: [Amount; 17],
    /// Mining.
    pub mining: Mining,
    /// The prologue's latches.
    pub opened: Opened,
    /// The day's budgets.
    pub budgets: DayBudgets,
    /// Buy-ins held in lobbies, by lobby and seat key.
    pub holds: Map<(Lobby, AccountId), Hold>,
    /// Seated tables.
    pub tables: Map<TableId, Table>,
    /// The lowest number the next table may carry.
    pub next_table: u64,
    /// Games suspended by a fault until a release.
    pub suspended: Set<GameId>,
    /// Session keys and mandates, by key.
    pub sessions: Map<AccountId, Session>,
    /// Session keys, by the account they sign for (`keys.rs`).
    pub keys: Map<AccountId, crate::keys::KeyRing>,
    /// Stakes, by account.
    pub stakes: Map<AccountId, Stake>,
    /// The Ember's pool.
    pub pool: Pool,
    /// The bank.
    pub bank: Bank,
    /// Embers not yet paid out for growth.
    pub incentives: Amount,
    /// What stakers are owed.
    pub revenue: Revenue,
    /// Waiting swaps, by account.
    pub waiting: Map<AccountId, Waiting>,
    /// Waiting sales of Embers, by the price each names and then by account.
    pub waiting_sell_embers: Set<(Amount, AccountId)>,
    /// Waiting sales of MINE, by the price each names and then by account.
    pub waiting_sell_mine: Set<(Amount, AccountId)>,
    /// The swaps of the block being applied. Empty between blocks.
    pub batch: Vec<Order>,
    /// How incubation ends.
    pub ending: Ending,
    /// Who holds each validator's place, for pay.
    pub places: Vec<PlaceHolder>,
    /// Accounts that earn and hold no Embers: the project's named keys and validators' registered accounts.
    pub barred: Set<AccountId>,
    /// The ladder of tiers.
    pub ladder: Ladder,
    /// Changes of parameters announced and not yet in force, in the order announced.
    pub notices: Vec<Notice>,
    /// Accounts young enough to be newcomers, by the day each was made: an index of `accounts`,
    /// pruned as accounts pass `Params::invite_to_day` (GDD 9.5, "A kept newcomer").
    pub born: Set<(u64, AccountId)>,
    /// The forward on MINE's launch price.
    pub forward: Forward,
    /// Accounts' shares of the forward, by account.
    pub positions: Map<AccountId, Position>,
    /// Contracts that have settled and still have positions to pay, by contract.
    pub settled: Map<u32, Settled>,
    /// Public FIFO claims queue for unpaid NDF house profits, oldest entry first.
    pub fwd_queue: Map<u64, Queued>,
    /// Open house-backed NDF obligations with locked margin and reserved worst-case profit.
    pub fwd_obligations: Map<u64, FwdObligation>,
    /// MINE not yet paid out as rewards (GDD 9.5, "Rewards in MINE"; decision 116).
    pub rewards: Amount,
    /// The house bank.
    pub house: HouseBank,
    /// Open house books, by number.
    pub house_rounds: Map<u64, HouseRound>,
    /// Open shared rounds, by the number of their first book.
    pub house_shared: Map<u64, SharedRound>,
    /// The payout queue, by entry number, oldest first.
    pub house_queue: Map<u64, Queued>,
    /// Each table's open exposure.
    pub house_tables: Map<GameId, Exposure>,
    /// EDGE, by account.
    pub house_edge: Map<AccountId, EdgeAccount>,
    /// EDGE issued and not yet eligible, by the day it was finalized.
    pub house_pending: Map<u64, Amount>,
    /// The reward index after each day's close, by day.
    pub house_closes: Map<u64, u128>,
    /// Each game's jackpot pool, by game.
    pub house_pools: Map<GameId, JackpotPool>,
    /// Each account's casino day, by account.
    pub house_days: Map<AccountId, DayTally>,
    /// The Hearth.
    pub hearth: Hearth,
    /// The business pools (`biz.rs`): each pool's ledger and manifest, by `BusinessId`.
    pub biz_pools: Map<BusinessId, crate::biz::PoolLedger>,
    /// Open obligations, by pool and obligation number.
    pub biz_obligations: Map<(BusinessId, u64), crate::biz::Obligation>,
    /// Unfunded claims, by pool and queue entry.
    pub biz_queue: Map<(BusinessId, u64), crate::biz::PoolQueued>,
    /// Funded unpaid claims, by pool and claim number.
    pub biz_claims: Map<(BusinessId, u64), crate::biz::FundedClaim>,
    /// Per-account ownership ledgers, by pool and account.
    pub biz_accounts: Map<(BusinessId, AccountId), crate::biz::HolderAccount>,
    /// Units pending eligibility, by pool and the period they were issued in.
    pub biz_pending: Map<(BusinessId, u64), u128>,
    /// The reward index after each close, by pool and period.
    pub biz_closes: Map<(BusinessId, u64), u128>,
    /// Product registry entries, by pool and product.
    pub biz_products: Map<(BusinessId, ProductId), crate::biz::ProductEntry>,
    /// Per-product open worst case, by pool and product.
    pub biz_exposure: Map<(BusinessId, ProductId), Amount>,
    /// Approved unpaid fees, by pool and payee.
    pub biz_payables: Map<(BusinessId, crate::biz::PayeeRef), Amount>,
    /// Recorded receipts, by `(business, product, activity)`.
    pub biz_receipts: Map<crate::biz::ReceiptKey, crate::biz::Receipt>,
    /// Worst case admitted per product per window, by pool, product and window.
    pub biz_windows: Map<(BusinessId, ProductId, u64), Amount>,
    /// The PERP product's listings, keyed by their product id — one `PerpMarket` per
    /// `biz_products` entry the product admitted (`docs/build/PERP-PRODUCT.md` §3.1).
    pub perp_markets: Map<ProductId, crate::perp::PerpMarket>,
    /// The PERP product's positions, keyed by the same `(business, obligation)` as the pool's
    /// `biz_obligations` leaf they are bound to (PERP-PRODUCT §3.2).
    pub perp_positions: Map<(BusinessId, u64), crate::perp::PerpPosition>,
    /// The PERP liquidation index: `(market, contract, side bit, boundary, obligation) → ()`,
    /// ordered so the clock's mark-driven scan is bounded (PERP-PRODUCT §3.3).
    pub perp_open: Map<crate::perp::OpenKey, ()>,
    /// Rake attribution running sums and records, by pool, product and match (RAKE §5.3).
    pub biz_matches: Map<(BusinessId, ProductId, u64), crate::biz::MatchRake>,
    /// Curated ART releases (`art.rs`), by `release_id` (`kcodec` namespace `ka\x01`).
    pub art_releases: Map<u32, crate::art::ArtRelease>,
    /// The optional MEME launch market, keyed by its singleton.
    pub meme_markets: Map<(), crate::meme_curve::Market>,
    /// Balances of the traded MEME launch coin by holder.
    pub meme_holders: Map<AccountId, Amount>,
    /// Serialized ART editions (live and permanently burned tombstones), by `(release_id, serial)` (`ka\x02`).
    pub art_tokens: Map<(u32, u32), crate::art::ArtToken>,
    /// On-chain immutable ART release script manifests & metadata, by `release_id` (`ka\x04`).
    pub art_release_scripts: Map<u32, crate::art::ArtReleaseScript>,
    /// Chunked on-chain ART release bundle bytes, by `(release_id, chunk_index)` (`ka\x05`).
    pub art_release_script_chunks: Map<(u32, u32), Vec<u8>>,
    /// On-chain immutable ART dependency registry metadata (Art Blocks pattern), by `dep_id` (`ka\x06`).
    pub art_dependencies: Map<u32, crate::art::ArtDependency>,
    /// Chunked on-chain ART dependency library bytes, by `(dep_id, chunk_index)` (`ka\x07`).
    pub art_dep_chunks: Map<(u32, u32), Vec<u8>>,
    /// Pending in-block ART mint orders cleared uniformly at block end. Empty between blocks.
    pub art_mint_batch: Vec<crate::art::ArtMintOrder>,
    /// Pending in-block ART burn orders cleared uniformly at block end. Empty between blocks.
    pub art_burn_batch: Vec<crate::art::ArtBurnOrder>,
    /// Pending in-block secondary P2P ART buy bids cleared at block end. Empty between blocks.
    pub art_buy_batch: Vec<crate::art::ArtBuyOrder>,
    /// Derived ordered index of committed, unrevealed, unburned ART editions
    /// `(reveal_height, release_id, serial)` for bounded head-of-block auto-reveal (`AUD-03`).
    pub art_unrevealed: Set<(u64, u32, u32)>,
    /// Drop-token spot AMM pools, by asset (`spot.rs`).
    pub spot_pools: Map<crate::types::SpotAsset, crate::spot::SpotPool>,
    /// Spot LP redemption shares, by asset and account (`spot.rs`).
    pub spot_lp: Map<(crate::types::SpotAsset, AccountId), u128>,
    /// Permissionless SPOT LP reward accumulators and anti-JIT warmup state (`spot.rs`).
    pub spot_lp_rewards: Map<(crate::types::SpotAsset, AccountId), crate::spot::SpotLpReward>,
    /// Derived ordered index of pending SPOT LP warmups `(asset, pending_eligible_epoch, account)`.
    /// Lets `mature_pool_lps` graduate only mature entries in `O(1)` amortized per block.
    pub spot_lp_maturities: Set<(crate::types::SpotAsset, u64, AccountId)>,
    /// Resting spot limit orders, by asset and account (`spot.rs`).
    pub spot_limits: Map<(crate::types::SpotAsset, AccountId), crate::spot::SpotLimit>,
    /// Spot swap orders queued in the block being applied. Empty between blocks.
    pub spot_batch: Vec<crate::spot::SpotOrder>,
    /// Rule-bound market-maker rebalancing guard state (`mm_guard.rs`, D-307; leaf `kG`).
    pub mm_guard: crate::mm_guard::MmGuardState,
    /// Shared protocol quoting vault state (`quoting_vault.rs`; leaf `kVg`).
    pub quoting_vault: crate::quoting_vault::ProtocolVault,
    /// Per-market inventory caps and realized PnL for markets quoted by the protocol vault (`kVm`).
    pub vault_markets: Map<crate::quoting_vault::QuotedMarket, crate::quoting_vault::VaultMarket>,
    /// Unified D-495 zero-burn fee split ledger by product (`fee_split.rs`; leaf `kVf`).
    pub fee_splits: Map<crate::fee_split::FeeProduct, crate::fee_split::FeeBucket>,
    /// Operator-free HIP-2 SPOT ladders on a 0.3% grid (`quoting_vault.rs`; leaf `kVl`).
    pub spot_ladders: Map<crate::types::SpotAsset, crate::quoting_vault::SpotLadder>,
    /// External makers' resting two-sided SPOT quotes (`quoting_vault.rs`; leaf `kVq`).
    pub spot_quotes: Map<(crate::types::SpotAsset, AccountId), crate::quoting_vault::MakerQuote>,
    /// Per-epoch two-sided depth maker rebate scores (`quoting_vault.rs`; leaf `kVs`).
    pub maker_scores: Map<AccountId, crate::quoting_vault::MakerScore>,
    /// NDF VWAP integrity and open-interest guard (`quoting_vault.rs`; leaf `kVn`).
    pub ndf_guard: crate::quoting_vault::NdfVwapGuard,
    /// Curated ODDS v1 binary order-book markets (`odds_book.rs`; leaf `kDm`).
    pub odds_markets: Map<u32, crate::odds_book::OddsMarket>,
    /// Resting limit orders on ODDS v1 books (`odds_book.rs`; leaf `kDo`).
    pub odds_orders: Map<(u32, u64), crate::odds_book::OddsOrder>,
    /// Account share positions on ODDS v1 markets (`odds_book.rs`; leaf `kDp`).
    pub odds_positions: Map<(u32, AccountId), crate::odds_book::OddsPosition>,
    /// On-chain standings for dated ODDS v1 season markets (`odds_book.rs`; leaf `kDs`).
    pub odds_seasons: Map<u32, crate::odds_book::OddsSeason>,
    /// Latest accepted unbiasable VDF chain beacon (`Beacon::value`, updated by `market::beacon`).
    /// Sourced from the same hourly VDF beacon MINE uses (`docs/build/MINING.md` §5), never a
    /// producer-biasable block hash; mixed into ART edition seed derivation (`art::clear`).
    pub last_beacon: [u8; 32],
    /// Cumulative MINE vested from `RuleAccount::Investors` into `RuleAccount::InvestorsVested`
    /// across all finalized epochs (`floor(investors_mine * supply.mined / mined_cap)`).
    pub investors_vested_total: Amount,
    /// Cumulative MINE vested from `RuleAccount::Team` into `RuleAccount::TeamVested` across all
    /// finalized epochs (`floor(team_mine * supply.mined / mined_cap)`).
    pub team_vested_total: Amount,
    /// Active kernel rules version executing blocks (`INITIAL_RULES_VERSION` at genesis).
    pub rules_version: u32,
    /// State schema version carried in the globals leaf and snapshot header.
    pub schema_version: u32,
    /// Pending height-gated rules upgrade scheduled via `ChainInput::Notice`, if any.
    pub pending_upgrade: Option<PendingUpgrade>,
    /// Bridged/external asset balances by `(account, asset)` (leaf `kB`; empty for MINE-only accounts, D-505).
    pub external_balances: Map<(AccountId, AssetId), Amount>,
    /// Global bridge state (leaf `kX`; `Disabled` and `paused = true` at genesis, D-505).
    pub bridge: BridgeState,
    /// Validator economic bonds (leaf `kY`; empty at genesis with `min_bond = 0`, D-505).
    pub validator_bonds: Map<AccountId, ValidatorBond>,
    /// External oracle price feeds (leaf `kF`; empty at genesis, D-505).
    pub oracle_feeds: Map<u32, OracleFeedState>,
    /// Derived ordered index of due stake unbonding/lock expiries `(expiry_day, account)` (D-505).
    pub stake_expiries: Set<(u64, AccountId)>,
    /// Derived ordered index of accounts active in casino play on each day `(day, account)` (D-505).
    pub house_day_active: Set<(u64, AccountId)>,
    /// Derived index of accounts holding pending EDGE by finalization day `(day, account)` (D-505).
    pub house_pending_accounts: Set<(u64, AccountId)>,
    /// Derived index of accounts holding pending business-pool units `(business, at_close, account)` (D-505).
    pub biz_pending_accounts: Set<(BusinessId, u64, AccountId)>,
    /// Derived ordered index of `biz_receipts` insertion heights `(height, key)` for 24h TTL pruning (D-505).
    pub biz_receipt_expiries: Set<(u64, crate::biz::ReceiptKey)>,
    /// Derived ordered index of resting spot limit orders `(asset, side, price_key, account)` (D-505).
    pub spot_limit_index: Set<(crate::types::SpotAsset, crate::types::SpotSide, Amount, AccountId)>,
    /// Compact 1-bit-per-serial bitmap of permanently burned ART editions `(release_id, word_idx)` (D-505b).
    pub art_burn_bitmap: Map<(u32, u32), [u8; 32]>,
    /// Refundable storage deposits with 30-day TTL for optional non-account objects (D-505).
    pub storage_deposits: Map<(u8, Vec<u8>), StorageDeposit>,
    /// Active D-437 Hyperliquid-only bitset loss-claim airdrop configuration, if any (`None` at genesis).
    pub loss_claim: Option<LossClaimConfig>,
    /// Bitset nullifier pages (`32_768` bits per 4 KiB page) for D-437 loss-claim airdrop.
    pub loss_claim_nullifiers: Map<u16, [u8; 4096]>,
    /// Active D-437 Season 1 1-year linear points-farming configuration & cumulative progress (`None` at genesis).
    pub season1_points: Option<Season1PointsState>,
    /// Bitset nullifier pages (`32_768` bits per 4 KiB page) for D-437 Season 1 points claims.
    pub season1_points_nullifiers: Map<u16, [u8; 4096]>,
    /// Pending in-block MEME curve orders cleared uniformly at block end. Empty between blocks (D-505).
    pub meme_batch: Vec<crate::meme_curve::MemeOrder>,
    /// Unified vote-escrow pools, one per `StakeToken` (D-495).
    pub ve_pools: Map<crate::types::StakeToken, crate::staking::VePool>,
    /// Unified vote-escrow locks, keyed by `(StakeToken, AccountId)` (D-495).
    pub ve_locks: Map<(crate::types::StakeToken, AccountId), crate::staking::VeLock>,
    /// Scheduled vote-escrow affine weight deltas by `(StakeToken, epoch)` for O(1) settlement.
    pub ve_epoch_deltas: Map<(crate::types::StakeToken, u64), crate::staking::VeEpochDelta>,
    /// Ref-counted epoch `(acc_r, acc_er)` snapshots by `(StakeToken, epoch)` for O(1) lazy settlement.
    pub ve_epoch_snapshots: Map<(crate::types::StakeToken, u64), crate::staking::VeEpochSnapshot>,
    /// Per-drop 4-phase graduation state machines, by `SpotAsset`.
    pub drop_graduations: Map<crate::types::SpotAsset, crate::graduation::DropGraduation>,
    /// Sealed reverse-auction ask commitments, by `(SpotAsset, AccountId)`.
    pub grad_commits: Map<(crate::types::SpotAsset, AccountId), crate::graduation::GradCommit>,
    /// Active canonical `07 MEME` ticker English auctions, by normalized [`crate::meme_curve::TickerKey`] (D-435).
    pub meme_auctions: Map<crate::meme_curve::TickerKey, crate::meme_curve::MemeAuction>,
    /// Graduated canonical `07 MEME` ticker bonding-curve markets, by normalized [`crate::meme_curve::TickerKey`] (D-435).
    pub meme_tickers: Map<crate::meme_curve::TickerKey, crate::meme_curve::TickerMarket>,
    /// Canonical ticker token balances by `(TickerKey, AccountId)` (D-435).
    pub meme_ticker_holders: Map<(crate::meme_curve::TickerKey, AccountId), Amount>,
    /// Pending in-block canonical ticker curve orders cleared uniformly at block end. Empty between blocks (D-435).
    pub meme_ticker_batch: Vec<crate::meme_curve::TickerOrder>,
    /// Exponentially smoothed trailing settled canonical ticker auction clearing price (`Curve + Delta` floor, D-435).
    pub meme_trailing_clearing_price: Amount,
    /// Block timestamp (`ms`) when the most recent canonical `07 MEME` ticker auction settled (V4.2 R7 lazy 7d decay).
    pub meme_last_settled_ms: u64,
}

impl State {
    /// The state after the first block: 100 million MINE and 100,000 Embers locked in the pool,
    /// 20,000 Embers with the bank, 80,000 to be paid out, and nothing anywhere else (GDD 9.1, 9.5).
    pub fn genesis(params: Params) -> Result<State, &'static str> {
        params.check()?;
        let mut accounts = Map::new();
        let mut barred = Set::new();
        let keys = &params.keys;
        for key in [keys.treasury, keys.faucet_operator]
            .into_iter()
            .chain(keys.bots.iter().copied())
            .chain(keys.fleet.iter().copied())
        {
            accounts.insert(key, Account::default());
            barred.insert(key);
        }
        if barred.len() != 2 + keys.bots.len() + keys.fleet.len() {
            return Err("the project's named keys must all differ");
        }
        let supply = Supply {
            genesis: params.pool_mine
                + params.perp_house_mine
                + params.spot_liquidity_mine
                + params.mm_guard_mine
                + params.bots_genesis_mine
                + params.treasury_genesis_mine
                + params.spot_genesis_total_mine()
                + params.grad_treasury_mine
                + params.house.allocation
                + params.investors_mine
                + params.team_mine
                + params.loss_claim_mine
                + params.season1_points_mine
                + params.faucet_reserve,
            mined: 0,
            treasury_credit: 0,
            unchecked: 0,
            owed: 0,
            burned: 0,
            embers: params.pool_embers + params.bank_embers + params.incentive_embers,
            embers_destroyed: 0,
        };
        let mut state = State {
            custody: Map::new(),
            custody_beneficiaries: [None; 3],
            height: 0,
            time_ms: params.genesis_ms,
            epoch: 0,
            day: 0,
            supply,
            accounts,
            shares: Map::new(),
            rule: [0; 17],
            mining: Mining::default(),
            opened: Opened::default(),
            budgets: DayBudgets::default(),
            holds: Map::new(),
            tables: Map::new(),
            next_table: 0,
            suspended: Set::new(),
            sessions: Map::new(),
            keys: Map::new(),
            stakes: Map::new(),
            // With the forward the first block's MINE is the maker's, the bank's, the rewards'
            // and the market's reserve (`forward::genesis`), and no Ember exists.
            pool: Pool {
                embers: params.pool_embers,
                mine: if params.forward.on() {
                    0
                } else {
                    params.pool_mine
                },
            },
            bank: Bank {
                embers: params.bank_embers,
                mine: 0,
                busy: false,
                traded_epoch: 0,
            },
            incentives: params.incentive_embers,
            revenue: Revenue::default(),
            waiting: Map::new(),
            waiting_sell_embers: Set::new(),
            waiting_sell_mine: Set::new(),
            batch: Vec::new(),
            ending: Ending::default(),
            places: vec![PlaceHolder::Empty; params.target_places as usize],
            barred,
            ladder: Ladder::default(),
            notices: Vec::new(),
            born: Set::new(),
            forward: Forward::default(),
            positions: Map::new(),
            settled: Map::new(),
            fwd_queue: Map::new(),
            fwd_obligations: Map::new(),
            rewards: 0,
            house: HouseBank::default(),
            house_rounds: Map::new(),
            house_shared: Map::new(),
            house_queue: Map::new(),
            house_tables: Map::new(),
            house_edge: Map::new(),
            house_pending: Map::new(),
            house_closes: Map::new(),
            house_pools: Map::new(),
            house_days: Map::new(),
            hearth: Hearth::default(),
            biz_pools: Map::new(),
            biz_obligations: Map::new(),
            biz_queue: Map::new(),
            biz_claims: Map::new(),
            biz_accounts: Map::new(),
            biz_pending: Map::new(),
            biz_closes: Map::new(),
            biz_products: Map::new(),
            biz_exposure: Map::new(),
            biz_payables: Map::new(),
            biz_receipts: Map::new(),
            biz_windows: Map::new(),
            perp_markets: Map::new(),
            perp_positions: Map::new(),
            perp_open: Map::new(),
            biz_matches: Map::new(),
            art_releases: Map::new(),
            meme_markets: Map::new(),
            meme_holders: Map::new(),
            art_tokens: Map::new(),
            art_release_scripts: Map::new(),
            art_release_script_chunks: Map::new(),
            art_dependencies: Map::new(),
            art_dep_chunks: Map::new(),
            art_mint_batch: Vec::new(),
            art_burn_batch: Vec::new(),
            art_buy_batch: Vec::new(),
            art_unrevealed: Set::new(),
            spot_pools: Map::new(),
            spot_lp: Map::new(),
            spot_lp_rewards: Map::new(),
            spot_lp_maturities: Set::new(),
            spot_limits: Map::new(),
            spot_batch: Vec::new(),
            mm_guard: crate::mm_guard::MmGuardState::default(),
            quoting_vault: crate::quoting_vault::ProtocolVault::default(),
            vault_markets: Map::new(),
            fee_splits: Map::new(),
            spot_ladders: Map::new(),
            spot_quotes: Map::new(),
            maker_scores: Map::new(),
            ndf_guard: crate::quoting_vault::NdfVwapGuard::default(),
            odds_markets: Map::new(),
            odds_orders: Map::new(),
            odds_positions: Map::new(),
            odds_seasons: Map::new(),
            last_beacon: [0; 32],
            investors_vested_total: 0,
            team_vested_total: 0,
            rules_version: INITIAL_RULES_VERSION,
            schema_version: CURRENT_SCHEMA_VERSION,
            pending_upgrade: None,
            external_balances: Map::new(),
            bridge: BridgeState::default(),
            validator_bonds: Map::new(),
            oracle_feeds: Map::new(),
            stake_expiries: Set::new(),
            house_day_active: Set::new(),
            house_pending_accounts: Set::new(),
            biz_pending_accounts: Set::new(),
            biz_receipt_expiries: Set::new(),
            spot_limit_index: Set::new(),
            art_burn_bitmap: Map::new(),
            storage_deposits: Map::new(),
            loss_claim: None,
            loss_claim_nullifiers: Map::new(),
            season1_points: None,
            season1_points_nullifiers: Map::new(),
            meme_batch: Vec::new(),
            ve_pools: Map::new(),
            ve_locks: Map::new(),
            ve_epoch_deltas: Map::new(),
            ve_epoch_snapshots: Map::new(),
            drop_graduations: Map::new(),
            grad_commits: Map::new(),
            meme_auctions: Map::new(),
            meme_tickers: Map::new(),
            meme_ticker_holders: Map::new(),
            meme_ticker_batch: Vec::new(),
            meme_trailing_clearing_price: 0,
            meme_last_settled_ms: 0,
            params,
        };
        crate::forward::genesis(&mut state);
        crate::house::genesis(&mut state);
        crate::perp::genesis(&mut state);
        crate::spot::genesis(&mut state);
        crate::graduation::genesis(&mut state);
        state.rule_add(RuleAccount::Liquidity, state.params.spot_liquidity_mine);
        state.rule_add(RuleAccount::MarketMaker, state.params.mm_guard_mine);
        state.rule_add(RuleAccount::Investors, state.params.investors_mine);
        state.rule_add(RuleAccount::Team, state.params.team_mine);
        state.rule_add(RuleAccount::LossClaim, state.params.loss_claim_mine);
        state.rule_add(
            RuleAccount::Season1Points,
            state.params.season1_points_mine,
        );
        state.rule_add(RuleAccount::Bots, state.params.bots_genesis_mine);
        state.rule_add(RuleAccount::HeldBack, state.params.treasury_genesis_mine);
        state.rule_add(
            RuleAccount::GraduationTreasury,
            state.params.grad_treasury_mine,
        );
        // The faucet's reserve (D-418 / D-495): held by rule from block zero so grants pay immediately.
        state.rule_add(RuleAccount::Faucet, state.params.faucet_reserve);
        if state.params.faucet_reserve > 0
            && state.params.faucet_reserve >= state.params.faucet_opens_at
        {
            state.opened.faucet = true;
        }
        if state.params.bots_genesis_mine > 0
            && state.params.bots_genesis_mine >= state.params.tables_open_at
        {
            state.opened.tables_day = 1;
        }
        if state.params.staking_after_days == 0 {
            state.opened.staking = true;
        }
        Ok(state)
    }

    /// The balance of a rule-bound account.
    pub fn rule_balance(&self, account: RuleAccount) -> Amount {
        self.rule[account.index()]
    }

    /// Installs the D-497 loss-claim airdrop configuration at genesis (`height == 0`) before any blocks.
    pub fn install_genesis_loss_claim(
        &mut self,
        config: LossClaimConfig,
    ) -> Result<(), crate::effect::Refusal> {
        use crate::effect::Refusal;
        if self.height != 0 || self.loss_claim.is_some() || !self.loss_claim_nullifiers.is_empty() {
            return Err(Refusal::NotAllowed);
        }
        let available = self.rule_balance(RuleAccount::LossClaim);
        if config.claimed_total != 0
            || config.merkle_root == [0u8; 32]
            || config.expires_height == 0
            || config.pool_cap == 0
            || config.pool_cap > available
            || config.ve_lock_bps > 10_000
        {
            return Err(Refusal::LossClaimInvalid);
        }
        crate::apply::validate_loss_claim_config(&self.params, &config)?;
        self.loss_claim = Some(config);
        Ok(())
    }

    /// Installs the D-437 Season 1 linear points-farming configuration at genesis (`height == 0`).
    pub fn install_genesis_season1_points(
        &mut self,
        config: Season1PointsState,
    ) -> Result<(), crate::effect::Refusal> {
        use crate::effect::Refusal;
        if self.height != 0
            || self.season1_points.is_some()
            || !self.season1_points_nullifiers.is_empty()
        {
            return Err(Refusal::NotAllowed);
        }
        let available = self.rule_balance(RuleAccount::Season1Points);
        if config.claimed_total != 0
            || config.current_epoch == 0
            || config.merkle_root == [0u8; 32]
            || config.launch_ms < self.params.genesis_ms
            || config.pool_cap == 0
            || config.pool_cap > available
        {
            return Err(Refusal::Season1PointsInvalid);
        }
        self.season1_points = Some(config);
        Ok(())
    }

    /// How many general-lane transactions an account may send in this epoch: a base every
    /// account has, and one more for each `allowance_step` of MINE it has at stake, up to
    /// `allowance_extra_most` more (GDD 11, "one owner, many seats"; `docs/build/KEYS.md`,
    /// "The allowance").
    ///
    /// **Linear, so that many accounts gain nothing.** A balance split across N accounts gives
    /// the same extra in all as it gives one account, and N bases: what a farm of accounts
    /// gains is the base, which is small.
    ///
    /// **What counts:** ordinary MINE, mined MINE among it once checked, and staked MINE, all
    /// of which the account loses if it is lost. Not a grant's play-only MINE, which the faucet
    /// gives every new account, and not unchecked mined MINE: it can still be voided.
    ///
    /// **As the epoch began:** ordinary MINE that came in during this epoch is left out until
    /// the next, whatever became of it since (staked, or sent on). So moving MINE between
    /// accounts within an hour counts it once. Between hours it can be moved, once an hour,
    /// by a transfer that itself costs allowance; and only ordinary MINE moves at all.
    pub fn allowance_of(&self, id: &AccountId) -> u32 {
        let p = &self.params;
        let Some(account) = self.accounts.get(id) else {
            return p.general_allowance;
        };
        let received = if account.lane.received_epoch == self.epoch {
            account.lane.received
        } else {
            0
        };
        // Unchecked MINE (`fresh`) is left out: a void can take it back, so it stands for no work
        // yet, or a farm of fresh accounts would raise its allowance on claims it never proves.
        // A grant's MINE cannot be staked at all. MINE held as a buy-in or in a waiting swap
        // has left the account and is not counted either.
        let staked = self.stakes.get(id).map_or(0, |stake| stake.staked);
        let ve_staked = self
            .ve_locks
            .get(&(crate::types::StakeToken::Mine, *id))
            .map_or(0, |lock| lock.amount);
        let weight = (account.mine - account.fresh.min(account.mine))
            .saturating_add(staked)
            .saturating_add(ve_staked)
            .saturating_sub(received);
        let extra = (weight / p.allowance_step.max(1)).min(Amount::from(p.allowance_extra_most));
        p.general_allowance.saturating_add(extra as u32)
    }

    /// The buy-in of a tier as the ladder stands: its opening value over ten for each move
    /// (GDD 9.3; invariant 16).
    pub fn buy_in(&self, tier: u8) -> Option<Amount> {
        let opening = *self.params.tiers.get(tier as usize)?;
        Some(opening / ladder_divisor(self.ladder.moves))
    }

    /// A grant as the ladder stands: a first grant or a daily light, each a fixed number of lowest
    /// buy-ins (GDD 9.3, "The faucet").
    pub fn grant(&self, daily: bool) -> Amount {
        let opening = if daily {
            self.params.daily_light
        } else {
            self.params.first_grant
        };
        opening / ladder_divisor(self.ladder.moves)
    }

    /// The epoch at which incubation ends: the announced Big Bang, or the backstop.
    pub fn ending_epoch(&self) -> u64 {
        if self.ending.announced > 0 {
            self.ending.announced - 1
        } else {
            self.params.backstop_epoch
        }
    }

    /// Whether the staking window is open: the last `window_days` before incubation ends.
    pub fn in_window(&self) -> bool {
        !self.ending.done
            && self
                .epoch
                .saturating_add(self.params.window_days * self.params.day_epochs)
                >= self.ending_epoch()
    }

    /// Whether a key is one of the project's named keys, the treasury among them.
    pub fn is_project_key(&self, key: &AccountId) -> bool {
        *key == self.params.keys.treasury || self.is_service_key(key)
    }

    /// Whether a key is one of the project's named keys other than the treasury: the faucet's
    /// operator, a bot or a fleet account. Such a key does only its own job.
    pub fn is_service_key(&self, key: &AccountId) -> bool {
        let keys = &self.params.keys;
        *key == keys.faucet_operator || keys.bots.contains(key) || keys.fleet.contains(key)
    }

    /// Whether this binary supports executing `version`.
    pub const fn supports_rules_version(version: u32) -> bool {
        version >= INITIAL_RULES_VERSION && version <= MAX_SUPPORTED_RULES_VERSION
    }

    /// Cumulative investor and team release ceilings from finalized mining (D-486).
    ///
    /// Each total is `floor(allocation × supply.mined / mined_cap)`. The spendable
    /// amount for a future claim is the remaining balance in the group's vested account.
    #[must_use]
    pub fn insider_release_cap(&self) -> (Amount, Amount) {
        (self.investors_vested_total, self.team_vested_total)
    }

    /// If a pending rules upgrade activates at the next block (`self.height + 1`) and exceeds
    /// [`MAX_SUPPORTED_RULES_VERSION`], returns that pending upgrade so a validator can stop
    /// cleanly at `height - 1`.
    pub fn unsupported_upgrade_at_next_height(&self) -> Option<PendingUpgrade> {
        self.unsupported_upgrade_at_next_height_for(MAX_SUPPORTED_RULES_VERSION)
    }

    /// Same as [`State::unsupported_upgrade_at_next_height`], parameterized by the caller's
    /// maximum supported rules version.
    pub fn unsupported_upgrade_at_next_height_for(
        &self,
        max_supported: u32,
    ) -> Option<PendingUpgrade> {
        let pending = self.pending_upgrade?;
        let next_height = self.height.checked_add(1)?;
        (pending.due(next_height, self.time_ms) && pending.rules_version > max_supported)
            .then_some(pending)
    }

    /// Returns an account's effective rake credits at `self.day`, lazily applying
    /// `params.credit_keep_ppb` over `self.day.saturating_sub(account.credits_day)` days (D-505).
    pub fn effective_credits(&self, who: &AccountId) -> Amount {
        let Some(account) = self.accounts.get(who) else {
            return 0;
        };
        if account.credits == 0 {
            return 0;
        }
        let elapsed = self.day.saturating_sub(account.credits_day);
        if elapsed == 0 {
            return account.credits;
        }
        let keep = credit_keep_factor(self.params.credit_keep_ppb, elapsed);
        crate::num::mul_div(account.credits, keep, 1_000_000_000)
    }

    /// Materializes lazy credit decay onto `who`'s stored `Account` and advances `credits_day` to
    /// `self.day`. Must be called before adding new rake credits to `who`.
    pub fn touch_credits(&mut self, who: AccountId) -> Amount {
        let eff = self.effective_credits(&who);
        let day = self.day;
        if let Some(account) = self.accounts.get_mut(&who) {
            account.credits = eff;
            account.credits_day = day;
        }
        eff
    }

    /// Locks a refundable storage deposit for an optional state object `(kind, key)` with a
    /// `RSD_TTL_BLOCKS` expiry. Base accounts (`ka`) never require a deposit.
    pub fn lock_storage_deposit(
        &mut self,
        kind: u8,
        key: Vec<u8>,
        owner: AccountId,
        bytes: usize,
    ) -> Result<Amount, crate::effect::Refusal> {
        let deposit = rsd_amount(bytes);
        self.debit(owner, deposit)?;
        let expires_height = self.height.saturating_add(RSD_TTL_BLOCKS);
        self.storage_deposits.insert(
            (kind, key),
            StorageDeposit {
                owner,
                deposit,
                expires_height,
            },
        );
        Ok(deposit)
    }

    /// Releases a refundable storage deposit on manual cancellation/completion, refunding 100%
    /// of the deposit back to its owner. Returns the refunded amount (or 0 if none was attached).
    pub fn release_storage_deposit(&mut self, kind: u8, key: Vec<u8>) -> Amount {
        let Some(dep) = self.storage_deposits.remove(&(kind, key)) else {
            return 0;
        };
        if dep.deposit > 0 {
            self.credit(dep.owner, dep.deposit);
        }
        dep.deposit
    }
}
