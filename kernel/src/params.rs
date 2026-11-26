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
    /// The keys the protocol house-seating bots sit with (funded by the `2M` `RuleAccount::Bots`
    /// bucket; zero-mint, zero-MINE balance, barred from `ve_lock`).
    ///
    /// Distinct from Team's own active agent fleet wallets (D-436): Team's agent fleet wallets are
    /// ordinary accounts funded from Team's 30% (`d489_team` custody transfers), NOT listed here,
    /// so they play games and earn full winnings, drop tokens, `veDROP`, and `veMINE` identically
    /// to any other player or agent.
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
    /// Explicit chain admin signing keys. An empty list uses the genesis operator accounts.
    pub admin_keys: Vec<[u8; 32]>,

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
    /// unvested in `RuleAccount::Investors` and vests into `RuleAccount::InvestorsVested` (and on
    /// into `d489_investors` custody) in exact `1:2:2` lockstep with checked public mining
    /// (`floor(investors_mine * supply.mined / effective_mined_cap)`). Under D-436, vested MINE
    /// in `d489_investors` may be locked into `veMINE` (`1–60` months) via custody quorum.
    pub investors_mine: Amount,
    /// The team's share of all MINE at the first block: 30%, 300 million (D-304 revised). Starts
    /// unvested in `RuleAccount::Team` and vests into `RuleAccount::TeamVested` (and on into
    /// `d489_team` custody) in exact `1:2:2` lockstep with checked public mining
    /// (`floor(team_mine * supply.mined / effective_mined_cap)`). Under D-436, vested MINE in
    /// `d489_team` may be locked into `veMINE` (`1–60` months) or transferred to ordinary Team
    /// agent fleet wallets (outside `ProjectKeys::bots`), with all earnings 100% owned by Team.
    pub team_mine: Amount,
    /// Community Hyperliquid-only loss-claim reserve at genesis: 5%, 50 million (D-437). Credited
    /// at genesis to `RuleAccount::LossClaim`.
    pub loss_claim_mine: Amount,
    /// Supplemental Pre-Big Bang / Season 1 1-year linear points-farming pool at genesis: 10%,
    /// 100 million (D-437). Credited at genesis to `RuleAccount::Season1Points`, strictly excluded
    /// from `supply.mined` insider lockstep.
    pub season1_points_mine: Amount,
    /// Whether public mining credits the treasury 1:1 with mined MINE (`false` under D-495/D-497;
    /// `true` in legacy `Params::with_ember` tests).
    pub treasury_equal_credit: bool,
    /// Genesis MINE credited directly to `RuleAccount::Bots` from the 10% LP/treasury/bots slot
    /// (D-497: 2M MINE).
    pub bots_genesis_mine: Amount,
    /// Genesis MINE credited directly to `RuleAccount::HeldBack` (treasury) from the 10%
    /// LP/treasury/bots slot (D-497: 3M MINE).
    pub treasury_genesis_mine: Amount,
    /// Per-pool Day-0 MINE reserve seeded into each of the 6 product SPOT AMMs (`EDGE`, `RAKE`,
    /// `MYTH`, `ART`, `PERP`, `MEME`) at genesis (`0` under the 4-Phase Drop Graduation protocol;
    /// legacy Day-0 SPOT tests opt into a non-zero value).
    pub spot_genesis_pool_mine: Amount,
    /// Ring-fenced Drop Graduation Treasury allocation (`20,000,000 * MINE` = 2% of 1B total
    /// supply in settled; `0` in `with_ember`), credited to `RuleAccount::GraduationTreasury`.
    pub grad_treasury_mine: Amount,
    /// Enables the 4-Phase Drop Graduation Protocol (`Hybrid Design B` + `Rule G-Bound`): drops
    /// launch earn-only and non-transferable, graduating via commit-reveal reverse Treasury
    /// auction into protocol-owned `SpotPool`s (`true` in `settled`; `false` in `with_ember`).
    pub drop_graduation_enabled: bool,
    /// Enables curated ODDS v1 markets (`false` in `settled` and `with_ember` while ODDS stays
    /// frozen at genesis).
    pub odds_active: bool,
    /// Share of eligible product swap/protocol fees routed to active non-protocol SPOT LPs, in bps
    /// (`2_000` = 20%; `0` in `Params::with_ember`).
    pub lp_fee_share_bps: u16,
    /// Anti-JIT warmup epochs required after adding SPOT liquidity before LP fee-share rewards
    /// accrue (`72`; `0` disables).
    pub lp_reward_warmup_epochs: u64,
    /// Maximum loss-claim payout rate per unit of eligible loss in bps (`1_000` = 10%; `0` disables).
    pub loss_claim_max_rate_bps: u16,
    /// Maximum allowed volume-to-loss ratio (`VLR`) for loss-claim eligibility (`15`; `0` disables).
    pub loss_claim_max_vlr: u16,
    /// Share of approved loss-claim payouts locked into a 60-month `StakeToken::Mine` VE lock,
    /// in bps (`8_000` = 80% locked, 20% liquid; `0` disables).
    pub loss_claim_ve_lock_bps: u16,
    /// Per-market ODDS payout ceiling in bps of `spot_liquidity_mine` / liquidity backing
    /// (`150` = 1.5%; `0` disables).
    pub odds_max_payout_bps_of_liquidity: u16,
    /// Per-market ODDS open-interest cap in bps of liquidity backing (`500` = 5%; `0` disables).
    pub odds_oi_cap_bps_of_liquidity: u16,
    /// Inventory skew factor applied to resting ODDS vault quotes in bps (`200`; `0` disables).
    pub odds_skew_bps: u16,
    /// Require blind table seating / anti-collusion seat separation (`true` in settled; `false` in
    /// `with_ember`).
    pub table_blind_seating: bool,
    /// Require symmetric buy-in stacks when opening a table (`true` in settled; `false` in
    /// `with_ember`).
    pub table_symmetric_stack: bool,
    /// Cap on fee-to-token minting relative to Spot TWAP in bps (`7_500` = 0.75x TWAP, V5.1; `0`
    /// disables).
    pub fee_mint_twap_bps: u16,
    /// Lock duration in days on fee-minted transferable business tokens (`60`; `0` disables).
    pub fee_mint_lock_days: u64,
    /// Lifetime per-account faucet refill cap (`0` in settled — daily refills disabled; non-zero caps legacy/opt-in refills).
    pub faucet_lifetime_refill_cap: Amount,
    /// Checked mining epochs required to unlock bound pot winnings (`720`; `0` disables).
    pub faucet_pot_unlock_epochs: u64,
    /// Enforce D-498 anti-faucet-minting: bound MINE stakes/fees mint `0` transferable product
    /// tokens (`true` in settled; `false` in `with_ember`).
    pub faucet_zero_product_mint: bool,
    /// Maximum EDGE house fee-minting rate in bps of stake (`99` = `< 1%`; `0` disables).
    pub house_max_edge_mint_bps: u16,
    /// Vesting lock duration in days on newly minted EDGE shares (`180`; `0` disables).
    pub house_edge_lock_days: u64,
    /// Consecutive solvent house days required before newly minted EDGE unlocks (`7`; `0` disables).
    pub house_solvent_streak_days: u64,
    /// Maximum PERP open interest in bps of eligible pool depth (`40` = 0.4%; `0` disables).
    pub perp_oi_cap_bps_of_depth: u16,
    /// Target LP MINE threshold for the zero-bankroll PERP house vault (`5,000,000 * MINE` in
    /// settled; `0` disables bootstrap accrual and excess LP sweep in legacy Ember tests).
    pub perp_lp_target: Amount,
    /// Bootstrap admission capacity floor `K_min` for the zero-bankroll PERP house vault
    /// (`25,000 * MINE` in settled; `0` in `with_ember`) so Day-0 trades admit cleanly from
    /// `0 MINE` cash while OI and exposure caps bound early FIFO queue depth.
    pub perp_k_min: Amount,
    /// Per-account daily fee-mint & bootstrap accrual velocity cap per drop (`250 * MINE` in
    /// settled; `0` disables in `with_ember`, P1-1).
    pub daily_fee_mint_cap_per_account: Amount,
    /// Minimum adaptive daily fee-mint cap per account on thin drops (`15 * MINE` in settled;
    /// `0` disables adaptive thin-drop floor, V4 Guard D).
    pub thin_drop_min_daily_cap: Amount,
    /// Trailing 7-day daily drop fee scaling factor in basis points for the adaptive thin-drop
    /// velocity ceiling (`150` = `1.5%` in settled; `0` disables, V4 Guard D).
    pub thin_drop_fee_cap_bps: u16,
    /// Maximum per-account daily fee-mint cap during D-434 Phase-1 pre-graduation (`25 * MINE`
    /// in settled; `0` disables, V4 Guard D).
    pub pre_grad_daily_fee_mint_cap: Amount,
    /// Daily spot-mark movement clamp in basis points for `PerpUnderlier::Spot` listings
    /// (`50` = +-0.5%/day in settled; `0` disables in `with_ember`, P0-2 tightener).
    pub perp_mark_daily_clamp_bps: u16,
    /// Minimum chain days (`1-close` = `1`) a minted ART edition must wait before burning
    /// (`1` in settled; `0` disables in `with_ember`, P1-4).
    pub art_burn_lockout_days: u64,
    /// Minimum chain days (`1-close` = `1`) external-artist ART royalties remain escrowed
    /// before `PayPayable` drain (`1` in settled; `0` disables in `with_ember`, P1-4).
    pub art_royalty_escrow_days: u64,
    /// ART cost-basis burn cap (`burn_gross = min(mint_price, curve_bid)`): keeps appreciation
    /// excess inside `ArtRelease.reserve` while routing appreciation through `Curve + Delta`
    /// secondary sales (`true` in settled; `false` in `with_ember`, V4).
    pub art_cost_basis_burn_cap: bool,
    /// Number of epochs over which VE staking fee revenue streams linearly (`1_008`; `0` disables).
    pub ve_stream_epochs: u64,
    /// Warmup epochs after locking/adding VE stake before reward accrual begins (`72`; `0`
    /// disables).
    pub ve_warmup_epochs: u64,
    /// Minimum VE weight (`amount * seconds`) required to earn VE fee-router distributions (`0`
    /// disables).
    pub ve_min_weight: u128,
    /// Whether the D-495 zero-burn 50/50 fee router and vote-escrow settlement are active.
    pub fee_router_enabled: bool,
    /// Whether daily faucet claims top up `mine + bound` to `daily_light` (`false` in settled — daily refills disabled).
    pub faucet_top_up: bool,
    /// Per-account UTC-day cap on verified mining rewards (1,000 MINE in D-438 settled, 1,100 MINE
    /// with the 10% streak bonus; 0 disables).
    pub mining_daily_cap: Amount,
    /// Sustained single-account mining weight bonus in basis points (1,000 = +10% after
    /// `mining_streak_days` distinct UTC mining days in the trailing 30 days; 0 disables).
    pub mining_streak_boost_bps: u32,
    /// Distinct UTC mining days in the trailing 30-day window required for `mining_streak_boost_bps`.
    pub mining_streak_days: u8,
    /// The most that work (plus faucet advance when `!treasury_equal_credit`) can ever mint: 150 million.
    pub mined_cap: Amount,
    /// The miners' pool of the first era's epochs: 1,250 MINE (D-469 / MINE V2: up to 62.5 MINE
    /// per minute across 20-minute epochs).
    pub epoch_pool: Amount,
    /// Epochs in an era, after which the pool halves: 60,000 (833.3 days at 72 epochs/day), sized
    /// so that the schedule's whole sum, twice the first pool times the era, is exactly
    /// `mined_cap` (150M).
    pub halving_epochs: u64,
    /// Full-crowd mining threshold (zero in D-438 settled so the fixed 90,000 MINE/day pool splits
    /// directly among active miners, bounded per-wallet by `mining_daily_cap`). Each account's
    /// share of a minute's pool is `minute_pool / max(accounts, full_crowd)`.
    pub full_crowd: u32,
    /// Share of non-table book fees burned, in basis points (D-469 / MINE V2 §6.4, §7.2;
    /// Genesis): 5,000 (50% burned across EDGE house closes, ART/PERP/MYTH/ODDS/MEME business
    /// pool closes, and NDF forward fees). Tables already burn 50% of their 2% rake via
    /// `rake_burn_bps`.
    pub fee_burn_bps: u32,
    /// Whether drop holder units (EDGE, PERP, MYTH, RAKE) are non-transferable receipts with no
    /// drop-token spot pools (D-469 / MINE V2 §6.5, §7.2; Genesis). Fading of receipts by
    /// `credit_keep_ppb` ships via H3 upgrade.
    pub receipts_non_transferable: bool,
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
    /// The faucet's genesis reserve (PRRP-69): 1,000,000 MINE in `RuleAccount::Faucet` at the
    /// first block, funding a one-time 10 MINE starter grant for the first 100,000 accounts with
    /// no daily refills and no post-genesis faucet inflows.
    ///
    /// It is a genesis allocation to a rule-bound account, no one's balance, and never new supply:
    /// it counts in `supply.genesis`, and `effective_mined_cap()` stops `faucet_reserve` short of
    /// `mined_cap` (`149,000,000 MINE` mineable + `1,000,000 MINE` faucet = `150,000,000 MINE`) so
    /// all MINE ever issued stays `all_mine + house.allocation` (invariants 1, 2 and 15).
    pub faucet_reserve: Amount,
    /// Tables open when the bot pool first holds this: 72,000 MINE [H] (GDD 9.2, order 2).
    pub tables_open_at: Amount,
    /// Staking opens this many days after tables: 7 [H].
    pub staking_after_days: u64,

    // ---- The faucet (PRRP-69 / GDD 9.3; [H]) ----
    /// A one-time first grant on the opening ladder: 10 MINE (100 buy-ins of the lowest tier),
    /// capped across the first 100,000 accounts by `faucet_reserve = 1,000,000 MINE`. A grant is a
    /// fixed number of lowest buy-ins and moves with the ladder (10.7, invariant 16), so genesis
    /// requires a whole number of them.
    pub first_grant: Amount,
    /// A daily light on the opening ladder: `0` in settled mainnet (daily refills disabled; mining
    /// is the ongoing free-MINE faucet).
    pub daily_light: Amount,
    /// First grants in a day: 500.
    pub first_grants_a_day: u32,
    /// Daily lights in a day: `0` in settled mainnet (daily refills disabled).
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
    /// The most seats a table may have: 10, for ten-seat Hold'em (D-420). Batched seating still
    /// makes tables of at most `mine_table`'s tier rule (eight) for every game but those whose own
    /// most is higher. A genesis parameter: it is fixed for the chain's life unless a rules version
    /// moves it into state (`docs/build/UPGRADES.md`, section 5).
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
    /// The fewest blocks between a rules-upgrade notice and the height it names
    /// (`docs/build/UPGRADES.md`): 3,024,000, seven days at 200 ms a block, so that every operator
    /// has a week to install the binary before an unknown version would stop them.
    pub upgrade_lead_blocks: u64,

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
    /// The EDGE house bank's genesis allocation: `0` in settled zero-bankroll Papertrade mode
    /// (grows strictly from losing bets; `40,000,000 MINE` in legacy `with_ember` tests).
    pub allocation: Amount,
    /// Target LP MINE threshold (`5,000,000 MINE` in settled; `0` disables bootstrap multiplier
    /// and excess LP sweep in legacy `with_ember` tests). Once `tracked_lp >= lp_target` and
    /// `queue_debt == 0`, accrual returns to `1x` and surplus above `lp_target` sweeps to
    /// `fee_router`.
    pub lp_target: Amount,
    /// Below this equity the house keeps all its earnings (tier 1): `2,500,000 MINE` in settled.
    pub tier2_from: Amount,
    /// From this equity it pays all its earnings to EDGE holders (tier 3); between the two it
    /// splits them evenly (tier 2): `5,000,000 MINE` (`lp_target`) in settled.
    pub tier3_from: Amount,
    /// The protected floor K0, the achieved floor A at stage 1 (no buffer): `250,000 MINE` in
    /// settled (5% of `5M` `lp_target`). No holders' share is paid that would leave the house
    /// below `A + R`.
    pub floor: Amount,
    /// The least capacity K: `25,000 MINE` in settled zero-bankroll mode so Day-0 bets admit
    /// immediately from `0 MINE` cash while A1 (`0.5% K`) and A3 (`5% K`) bound early FIFO depth.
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
    /// The settled house mode (Zero-Initial-Bankroll Papertrade Contract Set 2 + P0-1 tightener):
    /// starts at `0 MINE` bankroll, grows strictly from losing bets up to `lp_target = 5M MINE`
    /// (`tier2_from = 2.5M`, `tier3_from = 5M`, `floor = 250k`, bootstrap `k_min = 25k`, A3
    /// `table_open_bps = 500`), sweeping excess above `5M` through `fee_router` once queue clear.
    pub fn settled() -> HouseParams {
        HouseParams {
            allocation: 0,
            lp_target: 5_000_000 * MINE,
            tier2_from: 2_500_000 * MINE,
            tier3_from: 5_000_000 * MINE,
            floor: 250_000 * MINE,
            k_min: 5_000 * MINE,
            book_bps: 200,
            long_book_bps: 50,
            casino_hour_bps: 1_000,
            table_hour_bps: 1_000,
            table_open_bps: 500,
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
    /// Limit new passive NDF exposure to two MINE of maximum gross payout per MINE posted.
    /// Fresh market-launch genesis enables this. Earlier networks retain their agreed rules.
    pub cap_gross_payout_at_twice_margin: bool,
    /// Minimum capacity floor `K_min` for the NDF house vault so recovery flow can drain a queue.
    pub k_min: Amount,
    /// Daily NDF fixing change clamp in basis points (`50` = +-0.5%/day; `0` disables).
    pub daily_clamp_bps: u16,
    /// Use 30-day median of daily TWAPs for settlement fixing (`true` in settled; `false` in `off()`).
    pub use_median_fixing: bool,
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
            position_bps: 200,
            open_cap_bps: 5_000,
            trade_cap_bps: 1_000,
            cap_gross_payout_at_twice_margin: true,
            k_min: 250_000 * MINE,
            daily_clamp_bps: 50,
            use_median_fixing: true,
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
            position_bps: 0,
            open_cap_bps: 0,
            trade_cap_bps: 0,
            cap_gross_payout_at_twice_margin: false,
            daily_clamp_bps: 0,
            use_median_fixing: false,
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
            // The chain of versions 0.3 to 0.8 predates decision 143's, D-304's and D-469's
            // splits: its supply is the old one, 100 million in the pool, 450 million mined and
            // 450 million of treasury credit, and no spot liquidity, investors', team's, full-crowd,
            // fee-burn or receipt rules.
            all_mine: 1_000_000_000 * MINE,
            pool_mine: 100_000_000 * MINE,
            perp_house_mine: 0,
            spot_liquidity_mine: 0,
            mm_guard_mine: 0,
            mm_guard: crate::mm_guard::MmGuardParams::off(),
            mined_cap: 450_000_000 * MINE,
            epoch_pool: 15_000 * MINE,
            halving_epochs: 15_000,
            full_crowd: 0,
            fee_burn_bps: 0,
            receipts_non_transferable: false,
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
            faucet_opens_at: 144_000 * MINE,
            faucet_reserve: 0,
            tables_open_at: 72_000 * MINE,
            first_grant: 20 * MINE,
            daily_light: 2 * MINE,
            daily_lights_a_day: 2_200,
            fleet_faucet_parts: 2,
            fleet_bots_parts: 1,
            bots_daily_budget: 7_200 * MINE,
            min_new_account: MINE,
            tiers: vec![MINE, 10 * MINE, 100 * MINE, 1_000 * MINE],
            allowance_step: 10 * MINE,
            house: HouseParams {
                allocation: 40_000_000 * MINE,
                lp_target: 0,
                tier2_from: 13_333_334 * MINE,
                tier3_from: 40_000_000 * MINE,
                floor: 2_000_000 * MINE,
                k_min: 700_000 * MINE,
                table_open_bps: 1_000,
                ..HouseParams::settled()
            },
            investors_mine: 0,
            team_mine: 0,
            loss_claim_mine: 0,
            season1_points_mine: 0,
            treasury_equal_credit: true,
            bots_genesis_mine: 0,
            treasury_genesis_mine: 0,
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
            perp_lp_target: 0,
            perp_k_min: 0,
            daily_fee_mint_cap_per_account: 0,
            thin_drop_min_daily_cap: 0,
            thin_drop_fee_cap_bps: 0,
            pre_grad_daily_fee_mint_cap: 0,
            perp_mark_daily_clamp_bps: 0,
            art_burn_lockout_days: 0,
            art_royalty_escrow_days: 0,
            art_cost_basis_burn_cap: false,
            ve_stream_epochs: 0,
            ve_warmup_epochs: 0,
            ve_min_weight: 0,
            fee_router_enabled: false,
            faucet_top_up: false,
            mining_daily_cap: 0,
            mining_streak_boost_bps: 0,
            mining_streak_days: 0,
            rake_burn_bps: 100,
            rake_places_bps: 50,
            rake_stakers_bps: 50,
            max_months: 48,
            staking_after_days: 7,
            ..Params::settled_hourly(keys, genesis_ms)
        }
    }

    /// The settled parameters (D-303 + D-305 + D-307 + D-418 + D-420 + D-434 + D-436 + D-437 + D-438 + D-486 + D-495 + D-496(c) + D-497 + PRRP-69 + V5.1 Calibration):
    /// 20-minute mining epochs (`epoch_ms = 1,200,000`, `minutes = 20`, `epoch_pool = 1,250 MINE`
    /// = up to 62.5 MINE/min / 90,000 MINE/day, `halving_epochs = 60,000`, `full_crowd = 0`,
    /// `credit_after_epochs = 2`), Community 30% (150M mining+faucet with 1M one-time starter
    /// faucet reserve = 10 MINE × first 100,000 accounts, no daily refills, and 149M mineable +
    /// 50M HL loss-claim + 100M Season 1 points), Investors 30% (300M), Team 30% (300M),
    /// LP/Treasury/Bots 10% (80M GraduationTreasury, 10M NDF, 5M MM guard, 3M Treasury, 2M Bots;
    /// zero-bankroll EDGE & SWAP PERP houses, zero Day-0 SPOT pools), zero burn everywhere, 50/50
    /// product/MINE fee router with 20% pro-rata LP incentives, 1–60 month vote-escrow staking,
    /// earn-first drop graduation (D-434), issuance-linked investor & team release (D-486),
    /// hardened faucet/red-team bounds, 1,000 MINE/day mining cap (1,100 MINE/day with 1.10×
    /// 7-of-30-day streak weight, D-438); no Ember.
    pub fn settled(keys: ProjectKeys, genesis_ms: u64) -> Params {
        Params {
            keys,
            admin_keys: Vec::new(),
            genesis_ms,
            epoch_ms: 1_200_000,
            day_epochs: 72,
            all_mine: 1_000_000_000 * MINE,
            pool_mine: 10_000_000 * MINE,
            perp_house_mine: 0,
            spot_liquidity_mine: 0,
            mm_guard_mine: 5_000_000 * MINE,
            investors_mine: 300_000_000 * MINE,
            team_mine: 300_000_000 * MINE,
            loss_claim_mine: 50_000_000 * MINE,
            season1_points_mine: 100_000_000 * MINE,
            treasury_equal_credit: false,
            bots_genesis_mine: 2_000_000 * MINE,
            treasury_genesis_mine: 3_000_000 * MINE,
            spot_genesis_pool_mine: 0,
            grad_treasury_mine: 80_000_000 * MINE,
            drop_graduation_enabled: true,
            odds_active: false,
            lp_fee_share_bps: 2_000,
            lp_reward_warmup_epochs: 72,
            loss_claim_max_rate_bps: 1_000,
            loss_claim_max_vlr: 15,
            loss_claim_ve_lock_bps: 8_000,
            odds_max_payout_bps_of_liquidity: 150,
            odds_oi_cap_bps_of_liquidity: 500,
            odds_skew_bps: 200,
            table_blind_seating: true,
            table_symmetric_stack: true,
            fee_mint_twap_bps: 7_500,
            fee_mint_lock_days: 60,
            faucet_lifetime_refill_cap: 0,
            faucet_pot_unlock_epochs: 720,
            faucet_zero_product_mint: true,
            house_max_edge_mint_bps: 99,
            house_edge_lock_days: 180,
            house_solvent_streak_days: 7,
            perp_oi_cap_bps_of_depth: 40,
            perp_lp_target: 5_000_000 * MINE,
            perp_k_min: 5_000 * MINE,
            daily_fee_mint_cap_per_account: 250 * MINE,
            thin_drop_min_daily_cap: 15 * MINE,
            thin_drop_fee_cap_bps: 150,
            pre_grad_daily_fee_mint_cap: 25 * MINE,
            perp_mark_daily_clamp_bps: 300,
            art_burn_lockout_days: 1,
            art_royalty_escrow_days: 1,
            art_cost_basis_burn_cap: true,
            ve_stream_epochs: 1_008,
            ve_warmup_epochs: 72,
            ve_min_weight: 10 * MINE * (30 * 86_400),
            fee_router_enabled: true,
            faucet_top_up: false,
            mining_daily_cap: 1_000 * MINE,
            mining_streak_boost_bps: 1_000,
            mining_streak_days: 7,
            mined_cap: 150_000_000 * MINE,
            epoch_pool: 1_250 * MINE,
            halving_epochs: 60_000,
            full_crowd: 0,
            fee_burn_bps: 0,
            receipts_non_transferable: false,
            minutes: 20,
            credit_after_epochs: 2,
            treasury_shares: TreasuryShares {
                places: 2_000,
                bench: 400,
                funded_seats: 800,
                evidence: 500,
                held_back: 4_300,
                faucet: 400,
                bots: 200,
                market_reserve: 400,
            },
            fleet_stop_bps: 500,
            fleet_stop_days: 30,
            // PRRP-69: zero post-genesis inflows into RuleAccount::Faucet so the 1,000,000 MINE
            // (100,000 × 10 MINE) starter grant pool is a hard lifetime ceiling.
            fleet_faucet_parts: 0,
            fleet_bots_parts: 1,
            faucet_opens_at: 200 * MINE,
            // PRRP-69: one-time 10 MINE starter grant capped at the first 100,000 accounts
            // (100,000 × 10 MINE = 1,000,000 MINE); daily refills are disabled.
            faucet_reserve: 1_000_000 * MINE,
            tables_open_at: 250 * MINE,
            staking_after_days: 0,
            first_grant: 10 * MINE,
            daily_light: 0,
            first_grants_a_day: 500,
            daily_lights_a_day: 0,
            bots_daily_budget: 1_800 * MINE,
            pool_floor_bps: 50,
            pool_top_bps: 100,
            pool_payout: PoolPayout::Faucet,
            net_loss_repaid_bps: 4_000,
            house_seats_most: 5,
            min_new_account: MINE / 10,
            evidence_bounty: 1_000 * MINE,
            tiers: vec![MINE / 10, MINE, 10 * MINE, 100 * MINE],
            ladder_days: 30,
            ladder_minutes: 100,
            ladder_floor_buy_ins: 3,
            min_seats: 2,
            max_seats: 10,
            rake_burn_bps: 0,
            rake_places_bps: 0,
            rake_stakers_bps: 200,
            dust_per_seat: 2,
            gap_ms: 3_600_000,
            table_max_ms: 3_600_000,
            notice_days: 30,
            month_days: 30,
            max_months: 60,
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
            invite_from_day: 0,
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
            upgrade_lead_blocks: 3_024_000,
            target_places: 31,
            general_lane: 2_000,
            play_lane: 2_000,
            mining_lane: 4,
            // V2 allowance (`MINE-ECONOMY-V2.md` §7.1): 20 base + up to 180 extra (1 per 3 MINE at
            // stake) = 200/epoch (600/hr), reaching cap at 540 MINE.
            general_allowance: 20,
            allowance_step: 3 * MINE,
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

    /// 20-minute mining epochs: the active settled default (D-303 + D-469).
    pub fn settled_20min(keys: ProjectKeys, genesis_ms: u64) -> Params {
        Params::settled(keys, genesis_ms)
    }

    /// Ready profile (`docs/build/MINE-EPOCH-STUDY.md`) for 10-minute mining epochs once the
    /// proof relay ships: preserves exact up to 62.5 MINE/min V2 pool, exact 150M `mined_cap`,
    /// exact 833.3-day halving eras, exact 24-hour day, 30-day daily fleet retirement, 4-year
    /// backstop, hourly general-lane allowance rate, and 1-hour EDGE casino A2 limits.
    pub fn settled_10min(keys: ProjectKeys, genesis_ms: u64) -> Params {
        Params {
            epoch_ms: 600_000,
            day_epochs: 144,
            epoch_pool: 625 * MINE,
            halving_epochs: 120_000,
            minutes: 10,
            credit_after_epochs: 2,
            fleet_stop_days: 30,
            backstop_epoch: 210_240,
            // 10 base + up to 90 extra = 100/epoch (600/hr), reaching cap at the same 540 MINE.
            general_allowance: 10,
            allowance_step: 6 * MINE,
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
            epoch_pool: 3_750 * MINE,
            halving_epochs: 20_000,
            minutes: 60,
            credit_after_epochs: 3,
            fleet_stop_days: 30,
            backstop_epoch: 35_040,
            general_allowance: 60,
            allowance_step: MINE,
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
        // The faucet's reserve is an advance on the treasury's equal credit, which is at most
        // `mined_cap` over the chain's life.
        if self.faucet_reserve > self.mined_cap {
            return Err("the faucet's reserve passes the treasury's whole credit");
        }
        if self.rake_burn_bps + self.rake_places_bps + self.rake_stakers_bps > 10_000
            || self.swap_fee_bps >= 10_000
            || self.fee_burn_bps > 10_000
        {
            return Err("the rake, the swap fee or the fee burn passes the whole");
        }
        if self.fee_router_enabled && (self.fee_burn_bps != 0 || self.rake_burn_bps != 0) {
            return Err("fee burn must be zero when the D-495 fee router is active");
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
        let mut parts = self
            .pool_mine
            .checked_add(self.perp_house_mine)
            .and_then(|v| v.checked_add(self.spot_liquidity_mine))
            .and_then(|v| v.checked_add(self.mm_guard_mine))
            .and_then(|v| v.checked_add(self.bots_genesis_mine))
            .and_then(|v| v.checked_add(self.treasury_genesis_mine))
            .and_then(|v| v.checked_add(self.spot_genesis_total_mine()))
            .and_then(|v| v.checked_add(self.grad_treasury_mine))
            .and_then(|v| v.checked_add(self.mined_cap))
            .and_then(|v| v.checked_add(self.loss_claim_mine))
            .and_then(|v| v.checked_add(self.season1_points_mine))
            .and_then(|v| v.checked_add(self.investors_mine))
            .and_then(|v| v.checked_add(self.team_mine));
        if self.lp_fee_share_bps > 10_000
            || self.loss_claim_max_rate_bps > 10_000
            || self.loss_claim_ve_lock_bps > 10_000
            || self.odds_max_payout_bps_of_liquidity > 10_000
            || self.odds_oi_cap_bps_of_liquidity > 10_000
            || self.odds_skew_bps > 10_000
            || self.house_max_edge_mint_bps > 10_000
            || self.perp_oi_cap_bps_of_depth > 10_000
            || self.perp_mark_daily_clamp_bps > 10_000
            || self.thin_drop_fee_cap_bps > 10_000
            || self.forward.daily_clamp_bps > 10_000
        {
            return Err("a basis-point bound passes the whole");
        }
        if self.treasury_equal_credit {
            parts = parts.and_then(|v| v.checked_add(self.mined_cap));
        }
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

    /// Maximum MINE that verified mining may mint over the schedule: `mined_cap` when the
    /// faucet reserve is an advance on `treasury_equal_credit`, or `mined_cap - faucet_reserve`
    /// when `treasury_equal_credit` is false so mining + faucet together equal `mined_cap` (D-495).
    pub fn effective_mined_cap(&self) -> Amount {
        if self.treasury_equal_credit {
            self.mined_cap
        } else {
            self.mined_cap.saturating_sub(self.faucet_reserve)
        }
    }

    /// Total genesis MINE allocated across all 6 Day-0 product SPOT AMM pools (`EDGE`, `RAKE`,
    /// `MYTH`, `ART`, `PERP`, `MEME`).
    pub fn spot_genesis_total_mine(&self) -> Amount {
        self.spot_genesis_pool_mine.saturating_mul(6)
    }

    /// Adaptive per-account daily fee-mint velocity cap (in MINE of fee/cost basis) for one drop:
    /// for `02 EDGE` and `04 SWAP PERP` (`is_house_or_perp == true`), R1 makes accrual natively
    /// sybil-invariant so `thin_drop_min_daily_cap = 0` and `pre_grad_daily_fee_mint_cap = 0`,
    /// keeping only the `daily_fee_mint_cap_per_account` (`250 MINE`) ceiling (V4.2 R2).
    pub fn effective_daily_fee_mint_cap_for(
        &self,
        trailing_daily_fees: Amount,
        is_pre_grad: bool,
        is_house_or_perp: bool,
    ) -> Amount {
        if is_house_or_perp {
            return self.daily_fee_mint_cap_per_account;
        }
        self.effective_daily_fee_mint_cap(trailing_daily_fees, is_pre_grad)
    }

    /// Adaptive per-account daily fee-mint velocity cap for one drop (V4 Guard D):
    /// `min(daily_fee_mint_cap_per_account, max(thin_drop_min_daily_cap, thin_drop_fee_cap_bps * trailing_daily_fees))`,
    /// capped at `pre_grad_daily_fee_mint_cap` during D-434 Phase-1 pre-graduation. Returns `0`
    /// when `daily_fee_mint_cap_per_account == 0`.
    pub fn effective_daily_fee_mint_cap(
        &self,
        trailing_daily_fees: Amount,
        is_pre_grad: bool,
    ) -> Amount {
        let ceiling = self.daily_fee_mint_cap_per_account;
        if ceiling == 0 {
            return 0;
        }
        let mut cap = if self.thin_drop_fee_cap_bps > 0 || self.thin_drop_min_daily_cap > 0 {
            let scaled = crate::num::part(
                trailing_daily_fees,
                u32::from(self.thin_drop_fee_cap_bps),
            );
            scaled.max(self.thin_drop_min_daily_cap).min(ceiling)
        } else {
            ceiling
        };
        if is_pre_grad && self.pre_grad_daily_fee_mint_cap > 0 {
            cap = cap.min(self.pre_grad_daily_fee_mint_cap);
        }
        cap
    }
}
