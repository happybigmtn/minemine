//! The parameters of genesis. Every number the kernel uses is here, named, with the passage of
//! `GDD.md` it comes from. A number the design tags [H] is a hypothesis: it is a parameter so that
//! the first measurement can replace it without touching a rule.

use crate::num::Amount;
use crate::types::AccountId;

/// One MINE in the smallest unit. Eighteen decimals, as the prototype's token and the local node
/// have; the design is silent on the unit (`LANE-REPORT.md`).
pub const MINE: Amount = 1_000_000_000_000_000_000;

/// One Ember in the smallest unit.
pub const EMBER: Amount = 1_000_000_000_000_000_000;

/// Fixed point for a price: MINE for one Ember, times this.
pub const PRICE_ONE: Amount = 1_000_000_000_000_000_000;

/// The project's keys that the kernel knows by name (GDD 9.9, "Two kinds of project account").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectKeys {
    /// The treasury: the builders' account. Liquid, may transfer, play and stake; capped (9.9).
    pub treasury: AccountId,
    /// The key that signs the faucet's grants after its check off the chain (9.3).
    pub faucet_operator: AccountId,
    /// The keys the project bots sit with. They buy in from the project bots' account (9.3).
    pub bots: Vec<AccountId>,
    /// The fleet's named mining accounts, at most ten (9.2).
    pub fleet: Vec<AccountId>,
}

/// The shares of the treasury's credit that pass to rule-bound accounts, in basis points
/// (GDD 9.9, the table "What the treasury's credit pays for"; all [H]). What is left is the builders'.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreasuryShares {
    /// Validators' places: 20%.
    pub places: u32,
    /// The bench: 4%.
    pub bench: u32,
    /// Funded seats: 8%, credited to the bot pool (GDD 9.9).
    pub funded_seats: u32,
    /// Evidence: 5%.
    pub evidence: u32,
    /// Held back: 3%.
    pub held_back: u32,
    /// The faucet and the daily light: 4%.
    pub faucet: u32,
    /// The project bots: 2%, credited to the bot pool.
    pub bots: u32,
    /// The market's reserve: 4%.
    pub market_reserve: u32,
}

impl TreasuryShares {
    /// The sum of the shares, which genesis requires to be at most 10,000.
    pub fn total(&self) -> u32 {
        self.places
            + self.bench
            + self.funded_seats
            + self.evidence
            + self.held_back
            + self.faucet
            + self.bots
            + self.market_reserve
    }
}

/// Which rule pays the bot pool's excess to players. The owner has not chosen (decision 69): the
/// island model proposes the faucet's rule, and names repaying net losers as the rule that needs
/// no check of device. `payout::rule` gives the implementation of each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolPayout {
    /// Divided equally, as a grant of bound MINE, among the accounts the faucet's check has
    /// passed and that played a heat that day.
    Faucet,
    /// Paid back to accounts that have lost net at public tables since they began, up to a part
    /// of the loss.
    NetLosers,
}

/// Every parameter of genesis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Params {
    /// The project's named keys.
    pub keys: ProjectKeys,

    // ---- Time (GDD 9, "Two words are used exactly") ----
    /// The time of the first block, in milliseconds. Epochs and days count from it.
    pub genesis_ms: u64,
    /// A mining epoch: one hour. Frozen.
    pub epoch_ms: u64,
    /// Mining epochs in a day: 24. Frozen.
    pub day_epochs: u64,

    // ---- Supply and mining (GDD 9.1; frozen by 10.6; D-304 revised + D-307) ----
    /// All MINE outside the EDGE house's genesis allocation: 960 million (D-304 + D-307: 30%
    /// investors, 30% team, 30% public, 10% market making & liquidity split into 40M EDGE house,
    /// 35M PERP house, 10M NDF passive AMM, 10M spot AMM seeds, 5M MM rebalancing guard). Beside
    /// `HouseParams::allocation` (40M), the two make exactly one billion.
    pub all_mine: Amount,
    /// The first block's share for the NDF passive AMM (D-307: 1.0%, 10 million MINE). With the
    /// forward it funds the passive maker (7M), bank (1M), rewards (1M) and `MarketReserve` (1M);
    /// with the Ember (legacy tests), the pool's 100 million.
    pub pool_mine: Amount,
    /// The first block's share for the PERP bankruptcy-remote house vault (D-307: 3.5%, 35 million
    /// MINE), credited at genesis to `State::biz_pools[PERP_BUSINESS_ID]`. Zero in legacy Ember
    /// tests.
    pub perp_house_mine: Amount,
    /// The first block's share for spot AMM liquidity seeding EDGE/MINE, RAKE/MINE, MYTH/MINE and
    /// PERP/MINE (D-307: 1.0%, 10 million MINE). Credited at genesis to `RuleAccount::Liquidity`,
    /// rule-bound and visible on chain.
    pub spot_liquidity_mine: Amount,
    /// The first block's share for the rule-bound market-maker rebalancing guard (D-307: 0.5%,
    /// 5 million MINE). Credited at genesis to `RuleAccount::MarketMaker`.
    pub mm_guard_mine: Amount,
    /// The investors' share of all MINE at the first block: 30%, 300 million (D-304 revised). Starts
    /// unvested in `RuleAccount::Investors` and vests into `RuleAccount::InvestorsVested` in exact
    /// lockstep with checked public mining (`floor(investors_mine * supply.mined / mined_cap)`).
    pub investors_mine: Amount,
    /// The team's share of all MINE at the first block: 30%, 300 million (D-304 revised). Starts
    /// unvested in `RuleAccount::Team` and vests into `RuleAccount::TeamVested` in exact lockstep
    /// with checked public mining (`floor(team_mine * supply.mined / mined_cap)`).
    pub team_mine: Amount,
    /// The most that work can ever mine: 150 million, half of the public's 300 million
    /// (D-304 revised). The treasury's equal credit has the same bound.
    pub mined_cap: Amount,
    /// The miners' pool of the first era's epochs: 15,000 MINE.
    pub epoch_pool: Amount,
    /// Epochs in an era, after which the pool halves: 5,000, sized so that the schedule's whole
    /// sum, twice the first pool times the era, is exactly `mined_cap`.
    pub halving_epochs: u64,
    /// Share periods in an epoch: 60, one a minute.
    pub minutes: u32,
    /// How many epochs must have begun after an epoch before its check makes it final: 3, which is
    /// the close of the second hour after the one mined (GDD 9.1, "Crediting"; decision 55; Mining
    /// build, 4.2). The beacon can pick only once claims have closed, at the close of the following
    /// hour, and the proofs can only follow the pick.
    pub credit_after_epochs: u64,
    /// The treasury's rule-bound shares [H].
    pub treasury_shares: TreasuryShares,
    /// The fleet stops for good when its share of a day's valid shares has been under this many
    /// basis points (500, 5%) for `fleet_stop_days` consecutive mined days (GDD 9.2; D-303).
    pub fleet_stop_bps: u32,
    /// Consecutive mined days below `fleet_stop_bps` before the fleet stops for good: 30 days.
    pub fleet_stop_days: u32,
    /// Of what the fleet mines, the faucet's parts against the bots' one: 2 (GDD 9.2, "2 : 1").
    pub fleet_faucet_parts: u32,
    /// The bots' part of what the fleet mines: 1.
    pub fleet_bots_parts: u32,

    // ---- The prologue (GDD 9.2; balances [H]) ----
    /// The faucet opens when its account first holds this: 144,000 MINE [H] (GDD 9.2, order 1).
    pub faucet_opens_at: Amount,
    /// Tables open when the bot pool first holds this: 72,000 MINE [H] (GDD 9.2, order 2).
    pub tables_open_at: Amount,
    /// Staking opens this many days after tables: 7 [H].
    pub staking_after_days: u64,

    // ---- The faucet (GDD 9.3; [H]) ----
    /// A first grant on the opening ladder: 20 MINE, which is 20 buy-ins of the lowest tier. A grant
    /// is that fixed number of lowest buy-ins and moves with the ladder (GDD 9.3, "The faucet";
    /// 10.7, invariant 16), so genesis requires a whole number of them.
    pub first_grant: Amount,
    /// A daily light on the opening ladder: 2 MINE, which is 2 lowest buy-ins. It moves with the ladder.
    pub daily_light: Amount,
    /// First grants in a day: 500.
    pub first_grants_a_day: u32,
    /// Daily lights in a day: 2,200.
    pub daily_lights_a_day: u32,
    /// What the project bots may lose in a day in the first era: 7,200 MINE. Halves with each era.
    pub bots_daily_budget: Amount,

    // ---- The bot pool's band (GDD 9.3, "The bot pool's band"; decisions 65 and 69). The owner
    // settled the band and that its excess reaches players; its numbers and the rule that pays
    // are PROPOSED by the island model and wait for the owner. ----
    /// The band's floor, in basis points of MINE in existence: 50, 0.5% [Proposed]. Under it, all
    /// of a day's staking revenue in MINE refills the pool and the treasury's credit reaches it.
    pub pool_floor_bps: u32,
    /// The band's top: 100, 1% [Proposed]. What the pool holds above it is paid to players. Zero
    /// switches the band off: the pool takes no revenue, pays nothing out, and is always credited.
    pub pool_top_bps: u32,
    /// The rule that pays the pool's excess to players: the faucet's [Proposed].
    pub pool_payout: PoolPayout,
    /// For the rule that pays net losers back: the most of a net loss that is repaid, in basis
    /// points: 4,000, two fifths (GDD 9.3, the table of rules).
    pub net_loss_repaid_bps: u32,
    /// A table with more house seats than this is a table kept waiting: allowed only at the
    /// lowest tier, and only beside buy-ins of a grant's bound MINE (10.7, invariant 6). 5, the
    /// largest minimum of house seats that section 7 gives a game with a public table: Lightning
    /// Roulette's. Roulette, Doubt, Hold the Line and Dream Catcher keep four; Promise's six
    /// leaves it no public table. It was 3 until the join lane switched the minimums on per
    /// game and Roulette's four were refused [H].
    pub house_seats_most: u8,

    // ---- Accounts ----
    /// The least a transfer must leave in an account it creates: 1 MINE (Economics, "Each kind of action").
    pub min_new_account: Amount,
    /// What one accepted report of evidence pays from the evidence account [H; the design gives no figure].
    pub evidence_bounty: Amount,

    // ---- Tables (GDD 9.3, 11; tiers and seats changeable on notice) ----
    /// The buy-in of each tier on the opening ladder, lowest first: 1, 10, 100 and 1,000 MINE. Each
    /// is ten times the one below (10.7, invariant 16). The ladder moves down by formula
    /// (`ladder_*` below); `State::buy_in` gives the buy-in in force.
    pub tiers: Vec<Amount>,
    /// The ladder is looked at every this many days: 30 (GDD 9.3, "The ladder of tiers moves by formula").
    pub ladder_days: u64,
    /// The minutes a day of the account whose mining share is "a person's day": 100 [H].
    pub ladder_minutes: u32,
    /// The ladder moves down by a power of ten when a person's day is under this many lowest
    /// buy-ins: 3 [H].
    pub ladder_floor_buy_ins: u32,
    /// The fewest seats a table may have. Two, for private rooms; the table layer holds public
    /// tiers to six.
    pub min_seats: u8,
    /// The most seats: 8.
    pub max_seats: u8,
    /// Of every table pool, burned: 1% (frozen: "the rake is 2% with half burned").
    pub rake_burn_bps: u32,
    /// Of every table pool, to validators' places: 0.5%.
    pub rake_places_bps: u32,
    /// Of every table pool, to stakers: 0.5%.
    pub rake_stakers_bps: u32,
    /// The most dust a division may leave unpaid, for each seat, in the smallest unit. The engine's
    /// rounding leaves under two units a seat. Dust is burned (GDD 9.3).
    pub dust_per_seat: Amount,
    /// A gap between two blocks longer than this returns every open table's buy-ins: one hour (10.7, invariant 6).
    pub gap_ms: u64,
    /// A table still open this long after it was seated is returned in full [the design is silent; one hour].
    pub table_max_ms: u64,

    // ---- Staking and rake credits (GDD 9.6, 9.7) ----
    /// Notice to leave a stake during incubation: 30 days.
    pub notice_days: u64,
    /// Days in a month of a lock: 30. Frozen with the lock curve.
    pub month_days: u64,
    /// The longest lock: 48 months. Frozen.
    pub max_months: u8,
    /// What a rake credit keeps of its value each day, in parts per billion: 998,102,795, which is
    /// a half every 365 days. Changeable on notice.
    pub credit_keep_ppb: u64,
    /// The most the play boost adds to a stake's weight, in basis points of the stake: 10,000, a
    /// boost of at most 2. Changeable on notice.
    pub boost_extra_bps: u32,
    /// The most of a day's staker revenue that stakes from the treasury receive: 20%. Frozen.
    pub treasury_cap_bps: u32,

    // ---- The Ember, its pool and the bank (GDD 9.5, 9.8; frozen by 10.6 except the fee) ----
    /// Embers in the pool at the first block: 100,000.
    pub pool_embers: Amount,
    /// The bank's endowment: 20,000 Embers [H].
    pub bank_embers: Amount,
    /// Embers to be paid out for growth: 80,000.
    pub incentive_embers: Amount,
    /// The swap fee, in basis points of what is sold: 25, the owner's figure. Fixed through
    /// incubation (GDD 9.5, "The fee"; 10.6): no `Change` names it, and the pool ends with incubation.
    pub swap_fee_bps: u32,
    /// A calm trade of the bank, in basis points of the pool's Embers: 10 [H] (GDD 9.5, the bank's line 4).
    pub bank_calm_bps: u32,
    /// A busy trade: 40 [H].
    pub bank_busy_bps: u32,
    /// No calm trade is larger than this many basis points of what the bank itself holds, counted
    /// in Embers at the pool's price: 50 [H] (GDD 9.5, the bank's line 5).
    pub bank_own_calm_bps: u32,
    /// Nor a busy trade than this: 200, four times the calm one [H].
    pub bank_own_busy_bps: u32,
    /// The bank's mood flips with one chance in this many each hour: 8.
    pub bank_flip_one_in: u8,
    /// A day's Embers are one part in this many of those not yet paid: 365 [H].
    pub incentive_days: u64,
    /// A kept newcomer is paid Embers worth up to this many lowest buy-ins a day: 50 [H]
    /// (GDD 9.5, "The rule"). Nothing is paid for rake.
    pub newcomer_cap_buy_ins: u32,
    /// Its inviter is paid this many basis points as much again: 2,500, a quarter.
    pub invite_reward_bps: u32,
    /// An account is a newcomer from this day of its life: 30.
    pub invite_from_day: u64,
    /// And until this day: 120.
    pub invite_to_day: u64,
    /// It is kept if it paid rake at a batched tier in at least this many of the last four weeks: 3.
    pub newcomer_weeks: u8,

    // ---- Guards on the incentive Embers. Each is PROPOSED by the kernel lane after a security
    // review and the island model's own finding (GDD 9.5, "What an owner of many accounts can
    // still do"), and is not the owner's: as 9.5 words the rule, an owner of many accounts that
    // names its own account as inviter draws 62.5 lowest buy-ins a day for each account, for a
    // few heats a month. Each guard is a parameter and has a value that switches it off. ----
    /// A newcomer is paid, over its whole life, Embers worth at most this many basis points of the
    /// rake it has itself paid at batched tiers: 8,000, so that with its inviter's quarter an
    /// owner of both draws no more than the rake paid. Zero switches the guard off. [Proposed]
    pub newcomer_rake_cap_bps: u32,
    /// A week counts toward "kept" only with at least this many heats finished at a batched tier
    /// in it: 3, one sitting. One or zero counts any heat. [Proposed]
    pub newcomer_week_heats: u32,
    /// Whether an inviter is paid only if it had played a heat at a public table or staked on a
    /// day before the newcomer's account existed. [Proposed]
    pub inviter_active_first: bool,
    /// The most that the newcomers one account invited may ask for in a day together, in lowest
    /// buy-ins: 200, four newcomers' whole asks. Zero switches the guard off. [Proposed]
    pub inviter_cap_buy_ins: u32,
    /// The backstop: the epoch at which the last batch runs if no Big Bang was announced: 35,040.
    pub backstop_epoch: u64,
    /// Days of notice before the Big Bang, which is also the length of the staking window: 30.
    pub window_days: u64,
    /// The Big Bang may not be set earlier than this many days after the first block: 180 (GDD 9.10).
    pub big_bang_min_days: u64,

    // ---- Notice (GDD 10.6) ----
    /// Days of notice for the counts of grants a day and the daily budgets: 7.
    pub notice_short_days: u64,
    /// Days of notice for what a staker has to price (the split of the unburned rake, the
    /// rake-credit half-life and cap): 30.
    pub notice_long_days: u64,

    // ---- Validators' places (GDD 9.9) ----
    /// The target number of places: 31.
    pub target_places: u8,

    // ---- Block space (Economics, "The principle"; all [H]) ----
    /// The most general-lane transactions in a block.
    pub general_lane: u32,
    /// The most play-lane transactions (entering and leaving a lobby) in a block.
    pub play_lane: u32,
    /// The most mining-lane items (closings of an hour) in a block.
    pub mining_lane: u32,
    /// The general-lane transactions every account may send in a mining epoch, whatever it
    /// holds: the base of its allowance (`State::allowance_of`).
    pub general_allowance: u32,
    /// The MINE at stake (ordinary and staked) that adds one transaction to an account's
    /// allowance for the epoch.
    pub allowance_step: Amount,
    /// The most transactions MINE at stake adds to one account's allowance.
    pub allowance_extra_most: u32,
    /// The most times one account may enter a lobby in a minute: 6.
    pub enters_a_minute: u32,
    /// The most times one account may leave a lobby in ten minutes: 3.
    pub leaves_in_ten_minutes: u32,
    /// The most swaps that waiting instructions add to one block's batch.
    pub waiting_per_block: u32,
    /// The most session keys an account may have at once (`keys.rs`).
    pub keys_most: u8,
    /// The blocks in a session key's day: its limit and its tip allowance count within one.
    pub key_day_blocks: u64,
    /// The most blocks ahead a session key's expiry may be set.
    pub key_life_blocks: u64,
    /// The most owners an account may have (`owners.rs`).
    pub owners_most: u8,
    /// The blocks a change of owners, or a grant over a prompt's ceilings, waits before it
    /// holds. Any owner may cancel it until then.
    pub owner_wait_blocks: u64,
    /// Removals and cancellings an account's strongest owner may still send in a mining epoch
    /// once the account's allowance of general transactions is spent.
    pub owner_spare_allowance: u32,
    /// The most a session key's daily limit may be when a passkey grants it at once, in lowest
    /// buy-ins as the ladder stands.
    pub prompt_limit_buy_ins: u32,
    /// The most its daily tip allowance may be then, in lowest buy-ins.
    pub prompt_tips_buy_ins: u32,
    /// The most blocks ahead its expiry may be set then.
    pub prompt_life_blocks: u64,
    /// The forward on MINE's launch price (GDD 9.5; `forward.rs`).
    pub forward: ForwardParams,
    /// The casino: one player against the house at the EDGE engine's payouts (GDD decision 144;
    /// `docs/build/HOUSE-API.md`; `house.rs`).
    pub house: HouseParams,
    /// The rule-bound market-maker rebalancing guard (D-307; `mm_guard.rs`).
    pub mm_guard: crate::mm_guard::MmGuardParams,
}

/// The parameters of house mode: the EDGE-1 economy of rsociety-company `products/edge`
/// (`docs/ECONOMY.md` there), scaled to MINE (GDD decision 144; `docs/build/HOUSE-API.md`). Every
/// bet pays the standard game's payout, edge included; each accepted bet's expected cost C is
/// credited to its player as EDGE, and a share of the house's daily earnings goes to EDGE holders.
/// Amounts that EDGE states against its 100,000,000 supply are ten times larger here, against
/// MINE's 1,000,000,000 [H].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HouseParams {
    /// The EDGE house bank's genesis allocation: 4% of all MINE, 40,000,000 MINE (D-304 revised:
    /// funded from the 10% market-making and liquidity bucket).
    pub allocation: Amount,
    /// Below this equity the house keeps all its earnings (tier 1): a third of the allocation,
    /// 13,333,334 MINE.
    pub tier2_from: Amount,
    /// From this equity it pays all its earnings to EDGE holders (tier 3); between the two it
    /// splits them evenly (tier 2): the allocation, 40,000,000 MINE.
    pub tier3_from: Amount,
    /// The protected floor K0, the achieved floor A at stage 1 (no buffer): 2,000,000 MINE [H]
    /// (5% of the 40M allocation), sized to the casino demand forecast (`docs/build/HOUSE-API.md`,
    /// "Sizing"): 114 days of the forecast's C and 171 of its daily spread. No holders' share is
    /// paid that would leave the house below A + R.
    pub floor: Amount,
    /// The least capacity K: 700,000 MINE [H] (1.75% of the 40M allocation, scaled proportionally
    /// from the old 1,750,000 of 100M), at which A1 (2% of K) admits 14,000 MINE of profit (a
    /// straight-up of 400 MINE), whatever the house's equity.
    pub k_min: Amount,
    /// A1: a book's maximum profit at most this share of K, in basis points: 200 (800,000 MINE at
    /// genesis equity of 40M).
    pub book_bps: u32,
    /// A1 for a book holding any bet whose top return is above 100 times its stake: 50, 0.5%
    /// of K (200,000 MINE at genesis equity; `docs/build/CASINO-SPEC.md`, Revision 3, "Limits").
    pub long_book_bps: u32,
    /// A2 summed across all tables: the whole casino's maximum profit accepted in an hour at
    /// most this share of K: 1,000 (4,000,000 MINE at genesis equity).
    pub casino_hour_bps: u32,
    /// A2: maximum profit accepted at a table in an hour at most this share of K: 1,000.
    pub table_hour_bps: u32,
    /// A3: open maximum profit at a table at most this share of K: 1,000.
    pub table_open_bps: u32,
    /// A4: all open maximum profit at most this share of K: 10,000.
    pub open_bps: u32,
    /// The least a book may stake: 0.1 MINE (G29).
    pub min_stake: Amount,
    /// The casino games switched on at genesis: bit `i` is game `house::CASINO_FIRST + i`
    /// (G24). Each later slice of the casino switches its game on here when it lands.
    pub games: u32,
    /// A book still open this long after acceptance, with no outcome of it yet, is returned
    /// whole: an hour. Books are drawn in seconds; this bounds a fault of the house layer only,
    /// and never touches a round any outcome of which exists.
    pub round_max_ms: u64,
    /// Length of the A2 exposure window in milliseconds: one wall-clock hour (3,600,000 ms),
    /// decoupled from `Params::epoch_ms` so shorter mining epochs never loosen hourly casino limits.
    pub hour_ms: u64,
}

impl HouseParams {
    /// The settled house mode, rescaled for the 40M EDGE house backing from D-304's 10%
    /// market-making and liquidity bucket (`docs/build/BANKRUPTCY-REMOTE.md`).
    pub fn settled() -> HouseParams {
        HouseParams {
            allocation: 40_000_000 * MINE,
            tier2_from: 13_333_334 * MINE,
            tier3_from: 40_000_000 * MINE,
            floor: 2_000_000 * MINE,
            k_min: 700_000 * MINE,
            book_bps: 200,
            long_book_bps: 50,
            casino_hour_bps: 1_000,
            table_hour_bps: 1_000,
            table_open_bps: 1_000,
            open_bps: 10_000,
            min_stake: MINE / 10,
            // American Roulette (100), Dragon Tiger (101), Craps, the Adit's Ridge (102), Crash,
            // the Adit's Evermore (103), Blackjack, the Adit's Span (104): its exact C is the
            // solver's (`docs/build/par/span.md`), Baccarat, the Adit's Zenith (105), Limbo, the
            // Adit's Reach (106), Sic Bo, the Adit's Pour (107), Dice, the Adit's Vane (108), and
            // coin flip, the Adit's Equinox (109).
            games: 0b11_1111_1111,
            round_max_ms: 3_600_000,
            hour_ms: 3_600_000,
        }
    }
}

/// The parameters of the forward on MINE's launch price (GDD 9.5, version 0.9.1; decisions 91
/// to 116). Every number here is a hypothesis [H] until the staged launches have been played,
/// except the fee, which is the owner's figure for trading and is `Params::swap_fee_bps`.
///
/// A price is in units of 10^-12 USDC for one MINE and is a unit of quotation only: no USDC
/// exists on the chain. A unit of notional is 10^-9 USDC (`forward::SCALE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForwardParams {
    /// The maker's MINE at the first block: 10.5 million (D-304 revised: 0.35x of 30M, from the
    /// 35M NDF/TRADE house bucket) [H]. Zero switches the forward off, which is how the chain of
    /// versions 0.3 to 0.8 (the Ember's) is still built by its tests.
    pub maker_mine: Amount,
    /// The bank's MINE at the first block: 1.75 million (D-304 revised: 0.35x of 5M) [H].
    pub bank_mine: Amount,
    /// The MINE to be paid as rewards: 1.75 million (D-304 revised: 0.35x of 5M) [H].
    pub reward_mine: Amount,
    /// The price the first contract opens at: 0.001 USDC a MINE, 10^9 units (decision 108) [H].
    /// The floor is half of it.
    pub open_price: Amount,
    /// The floor steps up when the mean of the last `window_days` daily prices reaches this
    /// many floors: 3 (decision 109) [H].
    pub step_floors: u32,
    /// The days a contract settles on, the days the floor's mean is taken over, and the days
    /// before expiry in which the floor does not move: 30. The owner's for settlement.
    pub window_days: u32,
    /// The MINE of sets the maker keeps in the pool, in basis points of all MINE mined by
    /// work: 200 (decision 110) [H].
    pub depth_bps: u32,
    /// Never under this: 350,000 MINE (D-304 revised: 0.35x of 1M) [H].
    pub depth_least: Amount,
    /// Never over this: 1.75 million MINE (D-304 revised: 0.35x of 5M) [H].
    pub depth_most: Amount,
    /// The depth is brought up every this many of the forward's days: 30 [H].
    pub depth_days: u32,
    /// The maker's pool never holds more than this part of what the maker has, in basis
    /// points: 4,000, two fifths (decision 110) [H].
    pub maker_most_bps: u32,
    /// A calm trade of the bank is sized to move the price by this many basis points: 20 [H].
    pub bank_calm_bps: u32,
    /// A busy one: 80 [H].
    pub bank_busy_bps: u32,
    /// No calm trade posts more than this many basis points of what the bank holds: 50 [H].
    pub bank_own_calm_bps: u32,
    /// Nor a busy one more than this: 200 [H].
    pub bank_own_busy_bps: u32,
    /// The bank's chance of buying the side it holds less of rises from even by this many
    /// basis points: 4,000, to nine in ten (decision 112) [H].
    pub bank_lean_bps: u32,
    /// And reaches that when its net position is this part of what it holds, in basis points:
    /// 2,000, a fifth [H].
    pub bank_lean_at_bps: u32,
    /// The least MINE a trade puts into sets or takes out of them: a tenth of a MINE [H]. A
    /// close of a whole position may be smaller. It bounds what rounding can do to a day's
    /// price (`docs/build/FORWARD-BUILD.md`).
    pub min_trade: Amount,
    /// The maker adds depth, and the floor steps, only while the pool shows a price within
    /// this many basis points of the last closed day's: 50 (decision 125) [H]. A push of the
    /// price by `p` that has the maker add at the pushed price gains about `p` times its size
    /// over two, and costs half a percent in fees: under a push of one percent it loses. A
    /// push made in a day's last block moves that day's price half as far as the pool, so the
    /// band is half of that.
    pub depth_band_bps: u32,
    /// Depth the schedule asks for is added over this many blocks: 100 [H].
    pub depth_blocks: u32,
    /// The time the first contract's clock begins: until then no day of it closes and the bank
    /// does not trade, and its life is counted from the first block at or after it. Zero is
    /// genesis. A test network whose genesis sits before its start sets it to the start.
    pub open_ms: u64,
    /// One of the forward's days, in milliseconds, counted from genesis. The real rule is a
    /// UTC day, 86,400,000. A staged launch on the test network compresses it.
    pub day_ms: u64,
    /// A contract's life in the forward's days. Zero is the real rule: one contract, which
    /// expires when incubation ends (the Big Bang, or the backstop). Above zero the launch is
    /// staged: the contract expires after that many days and the next opens at its settlement
    /// price.
    pub life_days: u64,
    /// How often the bank trades, in blocks: 18,000, an hour at five blocks a second, under
    /// the real rule; 125 in a staged launch, a twenty-fourth of a compressed day. Periods are
    /// counted in heights and not in time, because a block's time is its leader's to set and
    /// its height is nobody's: the bank trades at the head of the block after each multiple of
    /// this height, as part of applying the block and before any of its transactions, from
    /// that block's draw (`BlockInputs::seed`). No transaction lands its trade, none can leave
    /// it out, and no leader can move it to another block.
    pub bank_blocks: u64,
    /// Bankruptcy-remote per-obligation worst-case profit cap in bps of NDF vault capacity (200 = 2%).
    /// Zero disables this cap.
    pub position_bps: u32,
    /// Bankruptcy-remote aggregate reserved-exposure cap in bps of NDF vault capacity (5,000 = 50%).
    /// Zero disables this cap.
    pub open_cap_bps: u32,
    /// Bankruptcy-remote per-trade cap on `FwdOpen` in bps of total NDF house backing
    /// (`maker + pool_in + bank.mine`, 1,000 = 10%). Zero disables this cap.
    pub trade_cap_bps: u32,
    /// Minimum capacity floor `K_min` for the NDF house vault so recovery flow can drain a queue.
    pub k_min: Amount,
}

impl ForwardParams {
    /// The passive NDF AMM as GDD 9.5 + D-307 sets it, on the real clock: funded from the 10M
    /// passive NDF AMM bucket (7M maker, 1M bank, 1M rewards, 1M market reserve) with zero house
    /// exposure or house obligations (PERP is the sole trading house).
    pub fn settled() -> ForwardParams {
        ForwardParams {
            maker_mine: 7_000_000 * MINE,
            bank_mine: 1_000_000 * MINE,
            reward_mine: 1_000_000 * MINE,
            open_price: 1_000_000_000,
            step_floors: 3,
            window_days: 30,
            depth_bps: 200,
            depth_least: 350_000 * MINE,
            depth_most: 1_750_000 * MINE,
            depth_days: 30,
            maker_most_bps: 4_000,
            bank_calm_bps: 20,
            bank_busy_bps: 80,
            bank_own_calm_bps: 50,
            bank_own_busy_bps: 200,
            bank_lean_bps: 4_000,
            bank_lean_at_bps: 2_000,
            min_trade: MINE / 10,
            depth_band_bps: 50,
            depth_blocks: 100,
            open_ms: 0,
            day_ms: 86_400_000,
            life_days: 0,
            bank_blocks: 18_000,
            position_bps: 0,
            open_cap_bps: 0,
            trade_cap_bps: 0,
            k_min: 250_000 * MINE,
        }
    }

    /// The staged launch for the test network (GDD 9.5, "Staged"): the same rules on a
    /// compressed clock. A day is ten minutes, so the 30 days of the fixing take five hours;
    /// a contract lives 432 days, which is three real days; the bank trades every 125 blocks,
    /// 25 seconds at five blocks a second and a twenty-fourth of a day. When a contract settles the next opens
    /// at its settlement price.
    pub fn staged() -> ForwardParams {
        ForwardParams {
            day_ms: 600_000,
            life_days: 432,
            bank_blocks: 125,
            ..ForwardParams::settled()
        }
    }

    /// No forward: the chain of versions 0.3 to 0.8.
    pub fn off() -> ForwardParams {
        ForwardParams {
            maker_mine: 0,
            bank_mine: 0,
            reward_mine: 0,
            ..ForwardParams::settled()
        }
    }

    /// Whether the chain has the forward.
    pub fn on(&self) -> bool {
        self.maker_mine > 0
    }
}

impl Params {
    /// The chain of versions 0.3 to 0.8 of the design: the Ember with its pool, its bank and its
    /// incentives, and no forward. Kept so that the Ember's rules stay under their tests until a
    /// later lane deletes both (`docs/build/FORWARD-BUILD.md`, "What remains of the Ember").
    pub fn with_ember(keys: ProjectKeys, genesis_ms: u64) -> Params {
        Params {
            pool_embers: 100_000 * EMBER,
            bank_embers: 20_000 * EMBER,
            incentive_embers: 80_000 * EMBER,
            forward: ForwardParams::off(),
            // The chain of versions 0.3 to 0.8 predates decision 143's and D-304's splits: its
            // supply is the old one, 100 million in the pool, 450 million mined and 450 million of
            // treasury credit, and no spot liquidity, investors' or team's share.
            all_mine: 1_000_000_000 * MINE,
            pool_mine: 100_000_000 * MINE,
            perp_house_mine: 0,
            spot_liquidity_mine: 0,
            mm_guard_mine: 0,
            mm_guard: crate::mm_guard::MmGuardParams::off(),
            mined_cap: 450_000_000 * MINE,
            halving_epochs: 15_000,
            investors_mine: 0,
            team_mine: 0,
            ..Params::settled_hourly(keys, genesis_ms)
        }
    }

    /// The settled parameters (D-303 + D-304 + D-305 + D-307): 20-minute mining epochs
    /// (`epoch_ms = 1,200,000`, `minutes = 20`, `epoch_pool = 5,000 MINE`,
    /// `halving_epochs = 15,000`, `credit_after_epochs = 2`), 30% investors (300M), 30% team
    /// (300M), 30% public (150M mined + 150M treasury equal credit), 10% market making and
    /// liquidity (40M EDGE house, 35M PERP house, 10M NDF passive AMM, 10M Spot AMM seeds, 5M MM
    /// rebalancing guard), 30-day daily fleet retirement (`fleet_stop_days = 30`), 4-year backstop,
    /// hourly general-lane allowance rate, and 1-hour EDGE casino A2 limits
    /// (`house.hour_ms = 3,600,000`); no Ember.
    pub fn settled(keys: ProjectKeys, genesis_ms: u64) -> Params {
        Params {
            keys,
            genesis_ms,
            epoch_ms: 1_200_000,
            day_epochs: 72,
            all_mine: 960_000_000 * MINE,
            pool_mine: 10_000_000 * MINE,
            perp_house_mine: 35_000_000 * MINE,
            spot_liquidity_mine: 10_000_000 * MINE,
            mm_guard_mine: 5_000_000 * MINE,
            investors_mine: 300_000_000 * MINE,
            team_mine: 300_000_000 * MINE,
            mined_cap: 150_000_000 * MINE,
            epoch_pool: 5_000 * MINE,
            halving_epochs: 15_000,
            minutes: 20,
            credit_after_epochs: 2,
            treasury_shares: TreasuryShares {
                places: 2_000,
                bench: 400,
                funded_seats: 800,
                evidence: 500,
                held_back: 300,
                faucet: 400,
                bots: 200,
                market_reserve: 400,
            },
            fleet_stop_bps: 500,
            fleet_stop_days: 30,
            fleet_faucet_parts: 2,
            fleet_bots_parts: 1,
            faucet_opens_at: 144_000 * MINE,
            tables_open_at: 72_000 * MINE,
            staking_after_days: 7,
            first_grant: 20 * MINE,
            daily_light: 2 * MINE,
            first_grants_a_day: 500,
            daily_lights_a_day: 2_200,
            bots_daily_budget: 7_200 * MINE,
            pool_floor_bps: 50,
            pool_top_bps: 100,
            pool_payout: PoolPayout::Faucet,
            net_loss_repaid_bps: 4_000,
            house_seats_most: 5,
            min_new_account: MINE,
            evidence_bounty: 1_000 * MINE,
            tiers: vec![MINE, 10 * MINE, 100 * MINE, 1_000 * MINE],
            ladder_days: 30,
            ladder_minutes: 100,
            ladder_floor_buy_ins: 3,
            min_seats: 2,
            max_seats: 8,
            rake_burn_bps: 100,
            rake_places_bps: 50,
            rake_stakers_bps: 50,
            dust_per_seat: 2,
            gap_ms: 3_600_000,
            table_max_ms: 3_600_000,
            notice_days: 30,
            month_days: 30,
            max_months: 48,
            credit_keep_ppb: 998_102_795,
            boost_extra_bps: 10_000,
            treasury_cap_bps: 2_000,
            // No Ember exists (decision 97).
            pool_embers: 0,
            bank_embers: 0,
            incentive_embers: 0,
            swap_fee_bps: 25,
            bank_calm_bps: 10,
            bank_busy_bps: 40,
            bank_own_calm_bps: 50,
            bank_own_busy_bps: 200,
            bank_flip_one_in: 8,
            incentive_days: 365,
            newcomer_cap_buy_ins: 50,
            invite_reward_bps: 2_500,
            invite_from_day: 30,
            invite_to_day: 120,
            newcomer_weeks: 3,
            newcomer_rake_cap_bps: 8_000,
            newcomer_week_heats: 3,
            inviter_active_first: true,
            inviter_cap_buy_ins: 200,
            backstop_epoch: 105_120,
            window_days: 30,
            big_bang_min_days: 180,
            notice_short_days: 7,
            notice_long_days: 30,
            target_places: 31,
            general_lane: 2_000,
            play_lane: 2_000,
            mining_lane: 4,
            // The allowance, scaled to 20-minute epochs (`docs/build/MINE-EPOCH-STUDY.md` §1.1):
            // 20 base + up to 180 extra (1 per 30 MINE at stake) = 200/epoch (600/hr), reaching
            // cap at the same 5,400 MINE.
            general_allowance: 20,
            allowance_step: 30 * MINE,
            allowance_extra_most: 180,
            enters_a_minute: 6,
            leaves_in_ten_minutes: 3,
            waiting_per_block: 64,
            // This lane's [H]: four keys (a phone, a browser, a paired computer and one spare);
            // a day and thirty days at five blocks a second.
            keys_most: 4,
            key_day_blocks: 432_000,
            key_life_blocks: 30 * 432_000,
            // The wallet lane's [H] (`docs/build/WALLET.md`): six owners; a day's wait; and what
            // one tap of a passkey may hand out at once: the page's own grant of 10,000 lowest
            // buy-ins a day (the owner's 10,000 MINE, 2026-11-15; it was 100), 2 of tips, for
            // seven days.
            owners_most: 6,
            owner_wait_blocks: 432_000,
            // Enough to remove every other owner and cancel what waits, floor >= owners_most (6).
            owner_spare_allowance: 8,
            prompt_limit_buy_ins: 10_000,
            prompt_tips_buy_ins: 2,
            prompt_life_blocks: 7 * 432_000,
            forward: ForwardParams::settled(),
            house: HouseParams::settled(),
            mm_guard: crate::mm_guard::MmGuardParams::settled(),
        }
    }

    /// 20-minute mining epochs: the active settled default (D-303).
    pub fn settled_20min(keys: ProjectKeys, genesis_ms: u64) -> Params {
        Params::settled(keys, genesis_ms)
    }

    /// Ready profile (`docs/build/MINE-EPOCH-STUDY.md`) for 10-minute mining epochs once the
    /// proof relay ships: preserves exact 250 MINE/min pool, exact 150M `mined_cap`, exact
    /// 5,000-hour halving eras, exact 24-hour day, 30-day daily fleet retirement, 4-year
    /// backstop, hourly general-lane allowance rate, and 1-hour EDGE casino A2 limits.
    pub fn settled_10min(keys: ProjectKeys, genesis_ms: u64) -> Params {
        Params {
            epoch_ms: 600_000,
            day_epochs: 144,
            epoch_pool: 2_500 * MINE,
            halving_epochs: 30_000,
            minutes: 10,
            credit_after_epochs: 2,
            fleet_stop_days: 30,
            backstop_epoch: 210_240,
            // 10 base + up to 90 extra = 100/epoch (600/hr), reaching cap at the same 5,400 MINE.
            general_allowance: 10,
            allowance_step: 60 * MINE,
            allowance_extra_most: 90,
            ..Params::settled(keys, genesis_ms)
        }
    }

    /// Legacy 60-minute (hourly) profile preserved for comparative study tests and the
    /// v0.3–v0.8 Ember rule suite (`Params::with_ember`).
    pub fn settled_hourly(keys: ProjectKeys, genesis_ms: u64) -> Params {
        Params {
            epoch_ms: 3_600_000,
            day_epochs: 24,
            epoch_pool: 15_000 * MINE,
            halving_epochs: 5_000,
            minutes: 60,
            credit_after_epochs: 3,
            fleet_stop_days: 30,
            backstop_epoch: 35_040,
            general_allowance: 60,
            allowance_step: 10 * MINE,
            allowance_extra_most: 540,
            ..Params::settled(keys, genesis_ms)
        }
    }

    /// Why these parameters cannot begin a chain, if they cannot.
    pub fn check(&self) -> Result<(), &'static str> {
        if self.epoch_ms == 0
            || self.day_epochs == 0
            || self.halving_epochs == 0
            || self.minutes == 0
            || self.minutes > 64
        {
            return Err(
                "time and the schedule need non-zero periods and at most 64 minutes an epoch",
            );
        }
        if self.pool_top_bps > 10_000
            || (self.pool_top_bps != 0 && self.pool_floor_bps >= self.pool_top_bps)
            || self.net_loss_repaid_bps > 10_000
        {
            return Err(
                "the bot pool's band needs a floor under its top, and both under the whole",
            );
        }
        let h = &self.house;
        if h.tier2_from > h.tier3_from
            || h.min_stake == 0
            || h.hour_ms == 0
            || [
                h.book_bps,
                h.long_book_bps,
                h.casino_hour_bps,
                h.table_hour_bps,
                h.table_open_bps,
                h.open_bps,
            ]
            .iter()
            .any(|b| *b > 10_000)
        {
            return Err("house mode's tiers are out of order, its least stake is zero, or a limit passes the whole");
        }
        if self.treasury_shares.total() > 10_000 {
            return Err("the treasury's shares pass the whole");
        }
        if self.rake_burn_bps + self.rake_places_bps + self.rake_stakers_bps > 10_000
            || self.swap_fee_bps >= 10_000
        {
            return Err("the rake or the swap fee passes the whole");
        }
        let f = &self.forward;
        if self.pool_mine == 0 || (self.pool_embers == 0) != f.on() {
            return Err(
                "the first block's MINE opens the Ember's pool or the forward, and one of them",
            );
        }
        if f.on() {
            let parts = f
                .maker_mine
                .checked_add(f.bank_mine)
                .and_then(|v| v.checked_add(f.reward_mine));
            if parts.is_none_or(|all| all > self.pool_mine)
                || self.bank_embers != 0
                || self.incentive_embers != 0
            {
                return Err("the maker, the bank and the rewards pass the first block's MINE, or Embers exist beside the forward");
            }
            // The floor is half the opening price, and a set must hold many units of MINE.
            if f.open_price < 2
                || !f.open_price.is_multiple_of(2)
                || f.open_price / 2 > crate::forward::FLOOR_MOST
                || f.step_floors < 2
                || f.window_days == 0
                || f.depth_days == 0
                || f.day_ms == 0
                || f.bank_blocks == 0
                || f.depth_blocks == 0
                || f.depth_band_bps > 10_000
                || f.maker_mine < f.depth_least
                || f.depth_least == 0
                || f.depth_least > f.depth_most
                || f.maker_most_bps > 10_000
                || f.bank_lean_bps > 5_000
                || f.bank_lean_at_bps == 0
                || f.bank_calm_bps > 10_000
                || f.bank_busy_bps > 10_000
                || f.bank_own_calm_bps > 10_000
                || f.bank_own_busy_bps > 10_000
                || f.position_bps > 10_000
                || f.open_cap_bps > 10_000
                || f.trade_cap_bps > 10_000
            {
                return Err(
                    "the forward's opening price, its periods or its bank are out of range",
                );
            }
        }
        self.mm_guard.check()?;
        // GDD 9.1 and D-304/D-307: all MINE is the first block's shares (the NDF passive AMM,
        // the PERP house vault, the spot AMM seeds, the MM guard, the EDGE house, the investors',
        // the team's) beside what work can mine and the treasury's equal credit. The EDGE house's
        // allocation stays outside `all_mine` so tests may scale the house alone, and
        // `all_mine + house.allocation` is one billion on the settled parameters.
        let parts = self
            .pool_mine
            .checked_add(self.perp_house_mine)
            .and_then(|v| v.checked_add(self.spot_liquidity_mine))
            .and_then(|v| v.checked_add(self.mm_guard_mine))
            .and_then(|v| v.checked_add(self.mined_cap))
            .and_then(|v| v.checked_add(self.mined_cap))
            .and_then(|v| v.checked_add(self.investors_mine))
            .and_then(|v| v.checked_add(self.team_mine));
        if parts.is_none_or(|all| all > u128::MAX / 4)
            || self
                .all_mine
                .checked_add(self.house.allocation)
                .is_none_or(|whole| whole > u128::MAX / 4)
        {
            return Err("all MINE must leave room for sums");
        }
        if parts != Some(self.all_mine) {
            return Err("the NDF pool, the PERP house, the spot liquidity, the MM guard, the mined part, the treasury's equal part, the investors' and the team's shares must be all MINE");
        }
        // The schedule's whole sum, twice the first pool times the era, must not pass the cap.
        let schedule = self
            .epoch_pool
            .checked_mul(2)
            .and_then(|v| v.checked_mul(self.halving_epochs as Amount));
        if schedule.is_none_or(|total| total > self.mined_cap) {
            return Err("the schedule would mine more than the cap");
        }
        if self.tiers.is_empty()
            || self.tiers.len() > 255
            || self.tiers.iter().any(|&t| t == 0 || t > self.mined_cap)
        {
            return Err("tiers need buy-ins above zero");
        }
        // Invariant 16: the buy-ins are always in the ratio 1 : 10 : 100 : 1,000, and a grant is a
        // fixed number of lowest buy-ins.
        if self
            .tiers
            .windows(2)
            .any(|w| w[0].checked_mul(10) != Some(w[1]))
        {
            return Err("each tier's buy-in is ten times the one below");
        }
        if !self.first_grant.is_multiple_of(self.tiers[0])
            || !self.daily_light.is_multiple_of(self.tiers[0])
            || self.ladder_days == 0
        {
            return Err(
                "a grant is a whole number of lowest buy-ins, and the ladder needs a period",
            );
        }
        if self.min_seats < 2 || self.max_seats < self.min_seats {
            return Err("a table needs two seats or more");
        }
        if self.max_months == 0
            || self.month_days == 0
            || self.credit_keep_ppb > 1_000_000_000
            || self.treasury_cap_bps > 10_000
        {
            return Err(
                "the lock curve, the credits' fading or the treasury's cap is out of range",
            );
        }
        if self.incentive_days == 0
            || self.bank_flip_one_in == 0
            || self.bank_calm_bps > 10_000
            || self.bank_busy_bps > 10_000
            || self.bank_own_calm_bps > 10_000
            || self.bank_own_busy_bps > 10_000
        {
            return Err("the Ember's daily part or the bank's sizes are out of range");
        }
        if self.invite_reward_bps > 10_000 || self.newcomer_weeks > 4 || self.target_places == 0 {
            return Err("an inviter's part passes the newcomer's, or there are no places");
        }
        if self.keys.fleet.len() > 10 {
            return Err("the fleet has at most ten accounts");
        }
        if self.general_allowance == 0 || self.allowance_step == 0 {
            return Err(
                "an account may send nothing, or MINE at stake adds a transaction for nothing",
            );
        }
        if self.keys_most == 0 || self.key_day_blocks == 0 || self.key_life_blocks == 0 {
            return Err("an account may have no session key, or a key's day or life is nothing");
        }
        if self.owners_most == 0
            || self.owner_wait_blocks == 0
            || self.prompt_life_blocks == 0
            || self.owner_spare_allowance < u32::from(self.owners_most)
        {
            return Err("an account may have no owner, a change of owners does not wait, or a prompt grants no time");
        }
        if self.fleet_faucet_parts + self.fleet_bots_parts == 0 {
            return Err("the fleet's division needs a part");
        }
        Ok(())
    }

    /// The mining epoch a time falls in.
    pub fn epoch_at(&self, time_ms: u64) -> u64 {
        time_ms.saturating_sub(self.genesis_ms) / self.epoch_ms
    }

    /// The day an epoch falls in.
    pub fn day_of(&self, epoch: u64) -> u64 {
        epoch / self.day_epochs
    }

    /// The era of the schedule an epoch falls in.
    pub fn era_of(&self, epoch: u64) -> u64 {
        epoch / self.halving_epochs
    }

    /// An amount of the first era, halved once for each era since.
    pub fn halved(&self, amount: Amount, epoch: u64) -> Amount {
        let era = self.era_of(epoch);
        if era >= 128 {
            0
        } else {
            amount >> era
        }
    }

    /// The miners' pool for one minute of an epoch: the epoch's pool in equal parts, rounded down (GDD 9.1).
    pub fn minute_pool(&self, epoch: u64) -> Amount {
        self.halved(self.epoch_pool, epoch) / self.minutes as Amount
    }
}
