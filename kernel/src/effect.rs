//! What a block did, and why an item was refused. Effects are for the node, the gateway and the
//! checks; nothing in the kernel reads them back.

use crate::num::Amount;
use crate::types::{
    AccountId, Asset, AssetId, BusinessId, GameId, ProductId, Side, SpotAsset, TableId,
};

/// Which non-table book burned a fee share (`Params::fee_burn_bps`, D-469 / MINE V2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeeBurnSource {
    /// EDGE house daily close (burned from the holders' distributable share).
    House,
    /// NDF forward trade fee (burned from `swap_fee_bps` at trade execution).
    Forward,
    /// ART venue settlement or a business pool period close.
    Biz(BusinessId),
}

/// Why the kernel refused something. A refusal changes nothing but, for a transaction whose nonce
/// was right, the signer's nonce and allowance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The custody signer set, action, or policy is invalid.
    CustodyConfig,
    /// Wrong proposal identity or sequence, expired proposal, or duplicate vote.
    CustodyProposal,
    /// Approval or the required timelock is still pending.
    CustodyNotReady,
    /// The block's height is not the next one.
    WrongHeight,
    /// The block's time is before the last block's.
    TimeWentBack,
    /// The signer has no account.
    NoAccount,
    /// The nonce is not the signer's next.
    BadNonce,
    /// The lane this item travels in is full for this block.
    LaneFull,
    /// The signer has used its allowance for this period.
    AllowanceSpent,
    /// An amount of zero.
    ZeroAmount,
    /// The sender does not hold what it would spend.
    Insufficient,
    /// The receiver is the sender.
    SelfTransfer,
    /// The receiver does not exist and the transfer would leave it under the least a new account must hold.
    NewAccountTooSmall,
    /// The receiver does not exist, and only MINE can make an account.
    NoSuchReceiver,
    /// The account already exists.
    AccountExists,
    /// This key may not do this: a project key outside its one job, or an account barred from Embers.
    NotAllowed,
    /// The faucet has not opened, or is out of grants for the day, or its account is short.
    FaucetShut,
    /// The account already had its first grant, or today's light, or has had no first grant yet.
    AlreadyGranted,
    /// Tables have not opened.
    TablesShut,
    /// No such tier.
    NoSuchTier,
    /// The key already has a buy-in held in this lobby.
    AlreadyHeld,
    /// The key has no buy-in held in this lobby.
    NotHeld,
    /// The project bots are out of budget for the day, or tried to sit above the lowest tier.
    BotsOut,
    /// The session key or mandate has expired, lacks the budget, or may not sit here.
    SessionRefused,
    /// The key is already delegated, or is not, or still has buy-ins held.
    SessionState,
    /// No such table, or its number is below the next allowed.
    NoSuchTable,
    /// The seats are too few, too many, repeated, or one has no buy-in held.
    BadSeats,
    /// The game is suspended after a fault.
    GameSuspended,
    /// No contract of the forward is open for trading.
    FwdShut,
    /// The trade mints no whole set, or is under the least a trade may be.
    FwdTooSmall,
    /// The trade would give less than the least the account said it would accept.
    FwdUnmet,
    /// The account has no such shares.
    FwdNoPosition,
    /// A sum of the forward's did not fit or would have gone below nothing, or the step left
    /// one of its invariants broken. Everything the step changed was put back.
    FwdFault,
    /// A forward trade or house-backed NDF obligation exceeded the NDF house's exposure caps.
    FwdLimit,
    /// The division does not add up to the pool less the rake.
    SplitDoesNotAddUp,
    /// Staking has not opened.
    StakingShut,
    /// A term was named where none may be, or none where one must be, or one out of range.
    BadTerm,
    /// The change would shorten a lock or a chosen term.
    LockShortened,
    /// No stake, or not enough staked.
    NoStake,
    /// The stake is locked: it leaves at the end of its lock.
    Locked,
    /// The window is not open.
    NotInWindow,
    /// The Ember has ended, and its pool with it.
    EmberEnded,
    /// The account already has a waiting swap, or has none.
    WaitingState,
    /// Instructions whose parts pass the whole, or name the account itself.
    BadInstructions,
    /// The mining epoch is already credited, not yet closed, or its shares are malformed.
    BadMiningClose,
    /// The announcement is too early, too late, or not the first.
    BadAnnouncement,
    /// No such place.
    NoSuchPlace,
    /// The evidence account cannot pay the bounty.
    EvidenceShort,
    /// The beacon is for an epoch already used or not yet begun.
    BadBeacon,
    /// The minute is not closed, has landed already, belongs to an hour that is final, or its
    /// accounts are out of order.
    BadMinute,
    /// The hour is already final or cannot yet be, or the accounts that passed are out of order.
    BadCheck,
    /// A first check for an account that has passed a check, that is the fleet's or the
    /// project's, that has nothing waiting, or that has been credited more minutes than a first
    /// check covers.
    BadFirstCheck,
    /// A change announced with too little notice, out of range, or with too many already waiting.
    BadNotice,
    /// The key that signed is not a session key of the account, or the key to revoke is not one.
    NoSuchKey,
    /// The session key's last height has passed.
    KeyExpired,
    /// The session key's scope does not cover this, or no session key may do it.
    OutOfScope,
    /// The session key would pass its daily limit.
    OverLimit,
    /// The session key would pass its daily tip allowance.
    OverTips,
    /// The signer is not an owner of the account, or a session key asked for what only an owner
    /// may: a change to the account's session keys or to its owners.
    NotOwner,
    /// The account already has as many session keys as an account may.
    KeysFull,
    /// The grant names the account itself, no scope or an unknown one, or an expiry that has
    /// passed or is further ahead than a key may live.
    BadKey,
    /// A passkey asked for a session key on terms over a ceiling a prompt may grant at once: the
    /// daily limit, the tip allowance or the expiry. Such terms take the delayed path.
    OverCeiling,
    /// A passkey asked for something only a plain key may sign: its prompt does not show what
    /// is signed, so it signs only what is bounded or delayed.
    NeedsKey,
    /// The account already has a change waiting, asked for by an owner at least as strong. One
    /// waits at a time.
    OwnerPending,
    /// The owner to add is already an owner.
    OwnerExists,
    /// The owner to remove is not an owner.
    NoSuchOwner,
    /// The account already has as many owners as an account may.
    OwnersFull,
    /// The change would leave the account with no owner.
    LastOwner,
    /// There is no waiting change to cancel.
    NothingPending,
    /// The waiting change is not this owner's to cancel: it removes this owner, or a stronger
    /// owner asked for it.
    Outranked,
    /// A house round's number is taken, or no such house round is open.
    HouseRound,
    /// A house round stakes less than the least, or names more than the stake and the cover.
    HouseStake,
    /// The house bank cannot cover the round: its cover is over what is free, over the share of
    /// the bank open covers may take, or the round's stake times its cover is over the limit.
    HouseLimit,
    /// The casino game is switched off, or is not a casino game.
    HouseShut,
    /// A jackpot pool's rule refused it: terms a pool may not have or that are not its own, a
    /// feed that is not the pool's exact fraction of the stake, a draw that is not for the pool as
    /// it stands, or an end of a pool whose game is on, has a book open, or has no one to pay.
    HousePool,
    /// A manifest's static checks failed (`biz::PoolManifest::check`).
    BadParam,
    /// No such business pool.
    NoSuchPool,
    /// No such product in the pool's registry, or a receipt kind the manifest does not declare.
    NoSuchProduct,
    /// The pool's lifecycle state does not carry this item (spec §6.2).
    PoolNotActive,
    /// An admission gate refused the obligation (A1–A4 of the manifest's `RiskPolicy`), or a
    /// proposal/amendment collided with what stands.
    PoolAdmission,
    /// The pool lacks what activation or funding asks of it.
    PoolNotFunded,
    /// The obligation is already settled or never was: the item's settlement is a no-op.
    ObligationSettled,
    /// A receipt already stands at this key with different data.
    ConflictingReceipt,
    /// The receipt's policy version is beyond `keep_versions` stale, or one never admitted.
    StalePolicy,
    /// A spot pool for this drop asset already exists.
    SpotPoolExists,
    /// A spot liquidity add or remove did not meet its minimum LP or reserve bounds.
    SpotSlippage,
    /// The PERP listing is not open for the item: it is degraded, settled or terminated, its
    /// mark is absent or stale, or its bound contract is not the underlier's current one —
    /// or the item asked a market the state does not have. Drain and settle still run.
    PerpShut,
    /// The PERP item's own terms are out of the listing's bounds: no leverage, margin below
    /// the floor or past the cap, notional past the cap, an open-interest or liability budget
    /// broken, a kept leg that cannot stand, or a quote the fill missed by more than
    /// `max_slippage_bps`.
    PerpTerms,
    /// A market-maker guard rebalance violated published thresholds, cooldown, direction,
    /// inventory, or per-window budget bounds (`mm_guard.rs`, D-307).
    MmGuardBound,
    /// No such curated ART release (`art.rs`).
    ArtNoSuchRelease,
    /// The ART release is paused or has not reached its `open_height`.
    ArtReleaseClosed,
    /// The ART release has reached its `max_mints` cumulative ceiling or active supply cap.
    ArtSupplyCap,
    /// No such serialized ART edition `(release, serial)`.
    ArtNoSuchToken,
    /// The ART edition has been permanently burned (tombstone, invariant `A3`).
    ArtTokenBurned,
    /// The ART edition is currently listed for P2P sale; unlist before transferring or burning.
    ArtTokenListed,
    /// The ART edition is not listed for P2P sale.
    ArtTokenNotListed,
    /// The ART edition already has a pending burn order in this block.
    ArtTokenPending,
    /// The 100-block P2P ask-change cooldown has not elapsed since the last listing.
    ArtAskCooldown,
    /// Buyer and seller are the same account or share a live owner key (invariant `A8`).
    ArtSelfMatch,
    /// The P2P buy bid `max_price` is below the token's active `ask_price`.
    ArtBidTooLow,
    /// The ART edition has not yet passed its commit-reveal height (`AUD-03`).
    ArtNotRevealed,
    /// The ART edition's `reveal_height` has not been reached yet (`AUD-03`).
    ArtRevealTooEarly,
    /// The ART edition has already been revealed (`AUD-03`).
    ArtAlreadyRevealed,
    /// The block's active rules version is newer than this binary supports (`docs/build/UPGRADES.md`).
    UnsupportedRulesVersion,
    /// The external asset bridge is disabled or paused (D-505).
    BridgeDisabled,
    /// The requested staged module requires a higher `State::rules_version` than currently active (D-505 H3).
    RulesVersionInactive,
    /// The D-497 loss-claim airdrop is inactive, expired, already claimed, exceeds cap, or failed proof verification.
    LossClaimInvalid,
    /// No expired optional object or storage deposit is eligible to sweep at the given `(kind, key)` (D-505).
    NothingToSweep,
    /// The shared protocol quoting vault cannot quote this market or hit its per-market inventory cap.
    VaultCap,
    /// The ODDS v1 market does not exist, is closed for trading, or is not yet resolved.
    OddsClosed,
    /// A canonical resource with the same unique key (e.g. a `07 MEME` ticker) already exists (D-435).
    AlreadyExists,
    /// The D-437 Season 1 points pool is inactive, expired, already claimed, exceeds the 365-day linear
    /// release ceiling or pool cap, or failed Merkle proof verification.
    Season1PointsInvalid,
}

/// Why a table's buy-ins went back in full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Returned {
    /// A gap of more than an hour between two blocks.
    Gap,
    /// The table stayed open past its limit.
    TooOld,
    /// Its game faulted before a round was completed.
    Fault,
    /// The house layer returned a house round whole.
    House,
}

/// One thing a block did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// A native custody call succeeded.
    Custody {
        /// Position in the block inputs.
        item: u32,
        /// Custody account.
        account: AccountId,
        /// Applied transition.
        change: crate::custody::Change,
    },
    /// A mining close credited released MINE directly to a genesis custodian.
    CustodyRelease {
        /// Finalized mining epoch.
        epoch: u64,
        /// Genesis custody destination.
        account: AccountId,
        /// Amount credited.
        amount: Amount,
    },
    /// The whole block was refused and the state is unchanged.
    BlockRefused(Refusal),
    /// An item was refused.
    Refused {
        /// Its position in the block.
        item: u32,
        /// Why.
        why: Refusal,
    },
    /// The beacon was refused.
    BeaconRefused(Refusal),
    /// A mining epoch was credited.
    Mined {
        /// The epoch.
        epoch: u64,
        /// What miners were credited in all, the fleet included.
        miners: Amount,
        /// The treasury's equal credit.
        treasury: Amount,
        /// Of the treasury's credit, what stayed with the builders.
        builders: Amount,
        /// Shares counted.
        shares: u64,
    },
    /// Investors and team vested in lockstep with a finalised mining epoch (D-304 revised).
    Vested {
        /// The finalised mining epoch that drove this vesting step.
        epoch: u64,
        /// MINE moved from `RuleAccount::Investors` to `RuleAccount::InvestorsVested`.
        investors: Amount,
        /// MINE moved from `RuleAccount::Team` to `RuleAccount::TeamVested`.
        team: Amount,
    },
    /// A minute's shares landed.
    MinuteLanded {
        /// The epoch.
        epoch: u64,
        /// The minute.
        minute: u8,
        /// One account's share.
        each: Amount,
        /// The accounts that shared the minute.
        shares: u32,
        /// What landed in accounts as provisional MINE.
        landed: Amount,
        /// What waits for the hour's check without having landed, with what was kept back
        /// against debts.
        waiting: Amount,
    },
    /// A new account's first check passed and its waiting shares landed.
    FirstChecked {
        /// The account.
        account: AccountId,
        /// What landed in it as provisional MINE, with what was kept back against a debt.
        landed: Amount,
        /// The minutes it was for.
        minutes: u8,
    },
    /// An hour's check voided shares.
    Voided {
        /// The epoch the shares were of.
        epoch: u64,
        /// Accounts whose shares of that epoch were void.
        accounts: u64,
        /// Provisional MINE taken back and destroyed.
        taken: Amount,
        /// Provisional MINE that could not be taken back, and is now owed.
        owed: Amount,
    },
    /// The fleet stopped for good.
    FleetStopped,
    /// A part of the prologue opened: 1 the faucet, 2 tables, 3 staking.
    Opened(u8),
    /// A table paid. `paid + burned + places + stakers` is the pool.
    TablePaid {
        /// The table.
        table: TableId,
        /// The pool it held.
        pool: Amount,
        /// What the seats were paid in all.
        paid: Amount,
        /// What was burned: 1% and the dust.
        burned: Amount,
        /// What went to validators' places.
        places: Amount,
        /// What went to stakers.
        stakers: Amount,
        /// Whether this was a fault paid by the last standings.
        fault: bool,
    },
    /// A poker table's pool paid: `paid + burned + places + stakers` is the pool, and the rake
    /// (`burned + places + stakers`, dust aside) is charged on `pot`, the chips that changed
    /// hands. `rake_by_seat` is the per-seat attribution the settlement carried.
    PotPaid {
        /// The table.
        table: TableId,
        /// The pool it held.
        pool: Amount,
        /// The raked base: the chips that changed hands.
        pot: Amount,
        /// What the seats were paid in all.
        paid: Amount,
        /// What was burned: the rake's burn part and the dust.
        burned: Amount,
        /// What went to validators' places.
        places: Amount,
        /// What went to stakers.
        stakers: Amount,
        /// `rake_by_seat[i]` is the rake charged against seat `i`'s record.
        rake_by_seat: Vec<Amount>,
    },
    /// A table's buy-ins went back in full.
    TableReturned {
        /// The table.
        table: TableId,
        /// The pool returned.
        pool: Amount,
        /// Why.
        why: Returned,
    },
    /// A standing instruction acted on MINE that arrived. `staked + swapped + sent + kept` is `arrived`.
    Instructed {
        /// The account.
        account: AccountId,
        /// What arrived.
        arrived: Amount,
        /// What was staked.
        staked: Amount,
        /// What went into the block's batch.
        swapped: Amount,
        /// What was sent on as an allowance.
        sent: Amount,
        /// What stayed.
        kept: Amount,
    },
    /// A standing instruction acted on Embers that arrived. `swapped + waiting + kept` is `arrived`.
    EmbersInstructed {
        /// The account.
        account: AccountId,
        /// What arrived.
        arrived: Amount,
        /// What went into the block's batch.
        swapped: Amount,
        /// What was added to the account's waiting swap.
        waiting: Amount,
        /// What stayed.
        kept: Amount,
    },
    /// The bank put its hourly trade into the batch.
    BankTraded {
        /// The asset it sells.
        sell: Asset,
        /// How much.
        amount: Amount,
        /// Its mood after this hour's draw.
        busy: bool,
    },
    /// The block's batch cleared at one price: every Ember sold bought `mine_out / embers_in` MINE.
    BatchCleared {
        /// MINE sold into the batch, after fees.
        mine_in: Amount,
        /// Embers sold into the batch, after fees.
        embers_in: Amount,
        /// MINE paid out.
        mine_out: Amount,
        /// Embers paid out.
        embers_out: Amount,
        /// Fees taken in MINE, to stakers.
        fee_mine: Amount,
        /// Fees taken in Embers, to stakers.
        fee_embers: Amount,
        /// Swaps carried out.
        cleared: u32,
        /// Swaps whose least was not met.
        unmet: u32,
    },
    /// A day's payment was made.
    DayPaid {
        /// MINE taken in for the days paid.
        mine_taken: Amount,
        /// MINE paid to stakes not made from the treasury.
        mine_paid: Amount,
        /// MINE paid to the treasury's stake.
        mine_treasury: Amount,
        /// MINE carried to the next day: dust, and what nobody was there to receive.
        mine_carried: Amount,
        /// MINE the bot pool's band took first (GDD 9.3, 9.6; decision 65).
        mine_pool: Amount,
        /// The day's Embers: one part in 365 of those not yet paid.
        embers_budget: Amount,
        /// Embers paid to kept newcomers.
        embers_newcomers: Amount,
        /// Embers paid to inviters.
        embers_invites: Amount,
        /// Embers paid to stakers: what newcomers and inviters left, and the swap fees paid in Embers.
        embers_stakers: Amount,
    },
    /// Validators' places were paid for the day.
    PlacesPaid {
        /// What went to outside operators.
        outsiders: Amount,
        /// What went to the project, for one place.
        project: Amount,
        /// What was stored for unfilled places.
        stored: Amount,
    },
    /// The bot pool paid what it held above its band's top to players (decision 69).
    PoolPaid {
        /// What the pool held above the top.
        excess: Amount,
        /// What was paid out of it.
        paid: Amount,
        /// The accounts paid.
        accounts: u32,
        /// Whether it was paid as a grant of bound MINE.
        bound: bool,
    },
    /// The ladder moved down by a power of ten, and every buy-in held in a lobby went back.
    LadderMoved {
        /// How many times it has now moved.
        moves: u8,
        /// The lowest buy-in from now on.
        lowest: Amount,
    },
    /// An announced change of a parameter came into force.
    Changed(crate::input::Change),
    /// A height-gated kernel rules upgrade was scheduled via notice (`docs/build/UPGRADES.md`).
    UpgradeScheduled {
        /// The rules version that will activate at `height`.
        rules_version: u32,
        /// The exact block height at which `rules_version` becomes active.
        height: u64,
    },
    /// A waiting rules upgrade was cancelled by a notice naming the active version.
    UpgradeCancelled {
        /// The rules version that will no longer activate.
        rules_version: u32,
        /// The height it was to activate at.
        height: u64,
    },
    /// A scheduled height-gated kernel rules upgrade activated at `height`.
    RulesActivated {
        /// The newly active rules version.
        rules_version: u32,
        /// The block height at which it activated.
        height: u64,
    },
    /// A trade with the forward's pool (GDD 9.5).
    FwdTraded {
        /// Who traded; `None` is the bank.
        account: Option<AccountId>,
        /// The side of the shares.
        side: Side,
        /// Whether the shares were opened with MINE, or closed for MINE.
        opened: bool,
        /// The MINE that went into sets, or came out of them, before the fee.
        mine: Amount,
        /// The shares opened or closed.
        shares: Amount,
        /// The fee, to stakers.
        fee: Amount,
    },
    /// One of the forward's days closed.
    FwdDay {
        /// The day.
        day: u64,
        /// Its price.
        price: Amount,
    },
    /// The forward's floor stepped up.
    FwdStepped {
        /// The new floor.
        floor: Amount,
        /// What Buy shares were paid or are owed for it, in all.
        paid: Amount,
        /// The MINE the maker put into its new pool.
        depth: Amount,
    },
    /// The maker put more MINE into its pool, by the depth schedule.
    FwdDeepened {
        /// How much.
        mine: Amount,
    },
    /// A contract of the forward settled.
    FwdSettled {
        /// The contract.
        contract: u32,
        /// The settlement price.
        price: Amount,
        /// What returned to the maker.
        maker: Amount,
        /// What the bank's shares were paid.
        bank: Amount,
        /// What was set aside for accounts' shares.
        reserved: Amount,
    },
    /// A contract of the forward was listed.
    FwdListed {
        /// The contract.
        contract: u32,
        /// Its floor: half its opening price.
        floor: Amount,
        /// The MINE the maker put into its pool.
        depth: Amount,
    },
    /// An account was paid what the forward owed it.
    FwdPaid {
        /// The account.
        account: AccountId,
        /// How much.
        mine: Amount,
    },
    /// A part of the forward's clock could not be carried out in this block and was left as
    /// it was: 1 a day's close, 2 a step of the floor, 3 a slice of depth, 4 the bank's trade,
    /// 5 the end of incubation.
    FwdFaulted {
        /// Which part.
        part: u8,
    },
    /// Rewards in MINE were paid for a day (GDD 9.5; decision 116).
    RewardsPaid {
        /// The day's budget.
        budget: Amount,
        /// Paid to kept newcomers.
        newcomers: Amount,
        /// Paid to their inviters.
        invites: Amount,
    },
    /// A house book was settled.
    HouseSettled {
        /// The book.
        round: u64,
        /// Who bet.
        account: AccountId,
        /// The game.
        game: GameId,
        /// What was staked.
        stake: Amount,
        /// Its frozen maximum profit.
        max_profit: Amount,
        /// What it returned, the stake included.
        returned: Amount,
        /// Of the profit, what was paid at once.
        paid: Amount,
        /// Of the profit, what waits in the queue.
        queued: Amount,
        /// The EDGE issued for it, in whole units.
        edge: Amount,
        /// What it won from its game's jackpot pool: not the house's, and no part of `returned`.
        jackpot: Amount,
    },
    /// A settling book's feed went into its game's jackpot pool, and may have won it.
    Jackpot {
        /// The game.
        game: GameId,
        /// The book.
        round: u64,
        /// Who bet.
        account: AccountId,
        /// What it fed, the reserve's part included.
        fed: Amount,
        /// What it won: zero, or the whole pool with its own part.
        won: Amount,
        /// The pool on show after it.
        balance: Amount,
    },
    /// A game that ended paid its jackpot pool out by the pool's rule.
    JackpotEnded {
        /// The game.
        game: GameId,
        /// The pool and its reserve.
        amount: Amount,
        /// The last player the final draw picked, for an end by draw.
        to: Option<AccountId>,
        /// The pool it rolled into, for an end by roll.
        rolled: Option<GameId>,
    },
    /// An account gave MINE to the Hearth.
    HearthGiven {
        /// The giver.
        account: AccountId,
        /// What it gave.
        amount: Amount,
    },
    /// An account that was down on the day took from the Hearth.
    HearthTaken {
        /// The taker.
        account: AccountId,
        /// What it took.
        amount: Amount,
        /// The EDGE of the day's books it cancelled with it, whole units: as much as it took,
        /// or what was still pending from the day if that was less.
        edge: Amount,
    },
    /// An account left light for the day's close (`hearth::leave`).
    HearthLeft {
        /// The giver.
        account: AccountId,
        /// What it left.
        amount: Amount,
    },
    /// A day's close paid an account its share of the light left (`hearth::share`).
    HearthShared {
        /// The day whose tally qualified it.
        day: u64,
        /// The receiver.
        account: AccountId,
        /// What it was paid, at most its `light_cap`.
        amount: Amount,
        /// The EDGE of the day's books it cancelled with it, whole units: as much as it was
        /// paid, or what that day had left if that was less — the take's rule at the close.
        edge: Amount,
    },
    /// A step of an open round was drawn: C credited on what is at risk next.
    HouseStepped {
        /// The round.
        round: u64,
        /// C credited, whole units.
        cost: Amount,
        /// The rest, in 10^-18 of a unit.
        cost_frac: u128,
    },
    /// A player's choice added to an open round's stake.
    HouseRaised {
        /// The round.
        round: u64,
        /// The account.
        account: AccountId,
        /// What it added.
        amount: Amount,
    },
    /// A queued winner was paid, in part or in full.
    HouseQueuePaid {
        /// The queue entry.
        entry: u64,
        /// The winner.
        account: AccountId,
        /// What was paid.
        amount: Amount,
    },
    /// A day's close (EDGE-1 section 3.2). `house + stakers = earnings`; `holders + retained =`
    /// the staker share after the floor's gate; the index rose by `step`.
    HouseClosed {
        /// The day closed.
        day: u64,
        /// House equity at the close's start.
        equity: Amount,
        /// The day's earnings X.
        earnings: Amount,
        /// The tiers' share to the house.
        house: Amount,
        /// The tiers' share to the stakers, before the gate.
        stakers: Amount,
        /// What EDGE holders were committed.
        holders: Amount,
        /// What no eligible EDGE could take (less than `house::MIN_SHARING` eligible), kept by the house
        /// as retained capital.
        retained: Amount,
        /// The index's step.
        step: u128,
        /// Eligible EDGE after the close's activation.
        supply: Amount,
    },
    /// An account claimed its accrued MINE.
    HouseClaimed {
        /// The account.
        account: AccountId,
        /// What it was paid.
        amount: Amount,
    },
    /// A house round went back whole: the stake to the account, the cover to the bank.
    HouseReturned {
        /// The round.
        round: u64,
        /// The account.
        account: AccountId,
        /// The stake returned.
        stake: Amount,
        /// Why.
        why: Returned,
    },
    /// Voluntary MINE was funded into the EDGE house backing (draining queued claims FIFO first).
    HouseFunded {
        /// The funding account.
        account: AccountId,
        /// How much MINE was contributed.
        amount: Amount,
    },
    /// The EDGE house irreversibly entered `WindingDown`.
    HouseWindDown,
    /// The EDGE house irreversibly entered `Retired`.
    HouseRetired,
    /// Voluntary MINE was funded into the NDF house backing (draining queued claims FIFO first).
    FwdFunded {
        /// The funding account.
        account: AccountId,
        /// How much MINE was contributed.
        amount: Amount,
    },
    /// The NDF house irreversibly entered `WindingDown`.
    FwdWindDown,
    /// The NDF house irreversibly entered `Retired`.
    FwdRetired,
    /// A house-backed NDF obligation settled (margin returned first; profit paid or queued FIFO).
    FwdHouseSettled {
        /// The obligation number.
        id: u64,
        /// The trader.
        account: AccountId,
        /// Locked margin.
        margin: Amount,
        /// Frozen worst-case profit.
        max_profit: Amount,
        /// Gross return, margin included.
        returned: Amount,
        /// Profit paid immediately out of NDF house backing.
        paid: Amount,
        /// Unpaid profit appended to the NDF FIFO claims queue.
        queued: Amount,
    },
    /// A queued NDF house winner was paid, in part or in full, from NDF house income or funding.
    FwdQueuePaid {
        /// The FIFO queue entry number.
        entry: u64,
        /// The claimant.
        account: AccountId,
        /// How much MINE was paid.
        amount: Amount,
    },
    /// The last batch ran and the Ember ceased to exist.
    LastBatch {
        /// Embers held by accounts and sold.
        embers_sold: Amount,
        /// MINE they received.
        mine_paid: Amount,
        /// Embers destroyed, those sold included.
        embers_destroyed: Amount,
        /// MINE that became the protocol's liquidity.
        liquidity: Amount,
    },
    /// A business pool changed lifecycle state (`biz.rs`, spec §6).
    PoolLifecycle {
        /// The pool.
        business: BusinessId,
        /// The state it entered.
        state: crate::biz::PoolState,
    },
    /// A business pool's amended manifest was announced or took effect.
    PoolAmended {
        /// The pool.
        business: BusinessId,
        /// The policy version it moved to.
        policy_version: u32,
    },
    /// A product of a business pool opened or closed to new obligations.
    PoolProduct {
        /// The pool.
        business: BusinessId,
        /// The product.
        product: ProductId,
        /// Whether it is open.
        open: bool,
    },
    /// MINE was funded into a business pool's backing.
    PoolFunded {
        /// The pool.
        business: BusinessId,
        /// The funder.
        account: AccountId,
        /// How much.
        amount: Amount,
    },
    /// A business pool's obligation settled (spec §4.1).
    PoolSettled {
        /// The pool.
        business: BusinessId,
        /// The obligation.
        obligation: u64,
        /// The account it paid.
        account: AccountId,
        /// What it returned.
        returned: Amount,
        /// The fee legs' total.
        fees: Amount,
        /// The funded claim it made, if any.
        claim: Option<u64>,
        /// The queue entry it made, if any.
        queued: Option<u64>,
    },
    /// A business pool's obligation went back whole.
    PoolRefunded {
        /// The pool.
        business: BusinessId,
        /// The obligation.
        obligation: u64,
        /// The account.
        account: AccountId,
        /// What was returned.
        amount: Amount,
    },
    /// A revenue receipt landed in a business pool.
    PoolRevenue {
        /// The pool.
        business: BusinessId,
        /// The product the receipt names.
        product: ProductId,
        /// The activity it settled.
        activity: u64,
        /// What it credited.
        amount: Amount,
    },
    /// An account claimed what a business pool's index accrued to it.
    PoolClaimed {
        /// The pool.
        business: BusinessId,
        /// The account.
        account: AccountId,
        /// What it was paid.
        amount: Amount,
    },
    /// An account collected a business pool's funded claim.
    PoolCollected {
        /// The pool.
        business: BusinessId,
        /// The account.
        account: AccountId,
        /// The claim.
        claim: u64,
        /// What it was paid.
        amount: Amount,
    },
    /// A business pool's queued claim was paid, in part or in full.
    PoolQueuePaid {
        /// The pool.
        business: BusinessId,
        /// The account.
        account: AccountId,
        /// What was paid.
        amount: Amount,
    },
    /// A participant's rake attribution was recorded (RAKE §2.1/§5.3).
    PoolAttributed {
        /// The pool.
        business: BusinessId,
        /// The product the activity settled under.
        product: ProductId,
        /// The product's match the activity belongs to.
        match_id: u64,
        /// The participant the share attributes to.
        account: AccountId,
        /// The attributed share.
        attributed: Amount,
        /// The match's charged rake.
        charged: Amount,
    },
    /// A business pool's payable was drained to its payee's owner (RAKE D4).
    PoolPayable {
        /// The pool.
        business: BusinessId,
        /// The payee the fee legs booked.
        payee: crate::biz::PayeeRef,
        /// The account the custody entry's owner resolved to.
        account: AccountId,
        /// What was paid.
        amount: Amount,
    },
    /// A business pool's period closed.
    PoolClosed {
        /// The pool.
        business: BusinessId,
        /// The period closed.
        period: u64,
        /// The pool's equity at the close's start.
        equity: Amount,
        /// The period's earnings.
        earnings: Amount,
        /// What the holders' share was committed.
        shared: Amount,
        /// What the floor's gate released of it.
        released: Amount,
        /// The index's step.
        step: u128,
        /// Eligible units after the close's activation.
        supply: Amount,
    },
    /// A curated ART release was admitted (`art.rs`).
    ArtReleaseAdmitted {
        /// The release id.
        release_id: u32,
        /// The artist receiving frozen royalties.
        artist: AccountId,
    },
    /// A curated ART release was paused or unpaused for primary minting.
    ArtReleasePaused {
        /// The release id.
        release_id: u32,
        /// Whether primary minting is paused.
        paused: bool,
    },
    /// An on-chain ART dependency library record was registered (awaiting chunks and seal).
    ArtDependencyRegistered {
        /// The dependency id.
        dep_id: u32,
    },
    /// One immutable chunk of an on-chain ART dependency library was stored.
    ArtDependencyChunkUploaded {
        /// The dependency id.
        dep_id: u32,
        /// Zero-based chunk index.
        chunk_index: u32,
        /// Byte length of this chunk.
        bytes: u32,
    },
    /// An on-chain ART dependency library was verified against its BLAKE3/SHA-256 digests and sealed permanently.
    ArtDependencySealed {
        /// The dependency id.
        dep_id: u32,
        /// Verified BLAKE3-256 digest of the stored bytes.
        stored_blake3: [u8; 32],
    },
    /// An on-chain ART release script record was registered for a release (awaiting chunks and seal).
    ArtReleaseScriptRegistered {
        /// The release id.
        release_id: u32,
    },
    /// One immutable chunk of an on-chain ART release bundle was stored.
    ArtReleaseScriptChunkUploaded {
        /// The release id.
        release_id: u32,
        /// Zero-based chunk index.
        chunk_index: u32,
        /// Byte length of this chunk.
        bytes: u32,
    },
    /// An on-chain ART release bundle was verified against its digests and sealed permanently.
    ArtReleaseScriptSealed {
        /// The release id.
        release_id: u32,
        /// Verified BLAKE3-256 digest of the stored chunk stream.
        stored_blake3: [u8; 32],
        /// Canonical AR-02 manifest BLAKE3-256 code hash matching `ArtRelease::code_hash`.
        code_hash_blake3: [u8; 32],
    },
    /// One or more ART editions minted during once-per-block uniform clearing.
    ArtMinted {
        /// The release id.
        release_id: u32,
        /// The buyer who minted.
        buyer: AccountId,
        /// The first serial assigned to this order.
        first_serial: u32,
        /// Number of editions minted (`1..=4`).
        count: u8,
        /// Base curve principal locked into `release.reserve`.
        base_price: Amount,
        /// Total mint fee (`artist_fee + pool_fee`).
        total_fee: Amount,
        /// Artist royalty accrued to frozen `K8` payable.
        artist_fee: Amount,
        /// Platform fee routed to the ART Business Pool (`BusinessId(4)`) vault.
        pool_fee: Amount,
        /// Gross MINE charged to the buyer (`base_price + total_fee`).
        gross_cost: Amount,
    },
    /// An ART edition was permanently burned back to the bonding curve reserve.
    ArtBurned {
        /// The release id.
        release_id: u32,
        /// The retired serial.
        serial: u32,
        /// The account that burned the edition.
        burner: AccountId,
        /// Exact curve reserve principal released.
        base_price: Amount,
        /// Total burn fee (`artist_fee + pool_fee`).
        total_fee: Amount,
        /// Artist royalty accrued to frozen `K8` payable.
        artist_fee: Amount,
        /// Platform fee routed to the ART Business Pool (`BusinessId(4)`) vault.
        pool_fee: Amount,
        /// Net MINE credited to the burner (`base_price - total_fee`).
        net_proceeds: Amount,
    },
    /// An ART edition transferred directly between accounts.
    ArtTransferred {
        /// The release id.
        release_id: u32,
        /// The edition serial.
        serial: u32,
        /// The previous owner.
        from: AccountId,
        /// The new owner.
        to: AccountId,
    },
    /// An ART edition was listed for P2P sale (fixed price or curve sell bid + premium).
    ArtListed {
        /// The release id.
        release_id: u32,
        /// The edition serial.
        serial: u32,
        /// The listing seller.
        seller: AccountId,
        /// Fixed ask price (`ask_mode == 0`) or curve-relative premium (`ask_mode == 1`) in MINE.
        ask: Amount,
        /// Pricing mode (`0 = Fixed`, `1 = CurvePlus`).
        ask_mode: u8,
    },
    /// An ART edition listing was cancelled by its owner.
    ArtUnlisted {
        /// The release id.
        release_id: u32,
        /// The edition serial.
        serial: u32,
        /// The owner who cancelled the listing.
        seller: AccountId,
    },
    /// A secondary P2P ART sale cleared deterministically once per block.
    ArtSold {
        /// The release id.
        release_id: u32,
        /// The edition serial.
        serial: u32,
        /// The winning buyer.
        buyer: AccountId,
        /// The selling owner.
        seller: AccountId,
        /// The uniform/second-price clearing price in MINE.
        clearing_price: Amount,
        /// Total secondary fee (`artist_fee + pool_fee + mine_staker_fee`).
        total_fee: Amount,
        /// Artist royalty accrued to frozen `K8` payable.
        artist_fee: Amount,
        /// Half of protocol secondary fee routed to the ART Business Pool (`BusinessId(4)`).
        pool_fee: Amount,
        /// Half of protocol secondary fee routed to staked MINE holders (`D-495`, zero burn).
        mine_staker_fee: Amount,
        /// Net proceeds credited to the seller (`clearing_price - total_fee`).
        seller_proceeds: Amount,
    },
    /// A queued ART mint, burn, or P2P buy order did not clear in the block's batch and was refunded.
    ArtOrderUnmet {
        /// The release id.
        release_id: u32,
        /// The token serial (`0` for mint orders).
        serial: u32,
        /// The account whose order did not clear.
        account: AccountId,
        /// Escrowed MINE refunded whole (`0` for burn orders).
        refunded: Amount,
    },
    /// A committed ART edition revealed its final seed from delayed beacon/view entropy (`AUD-03`).
    ArtRevealed {
        /// The release id.
        release_id: u32,
        /// The edition serial.
        serial: u32,
        /// The current owner of the edition.
        owner: AccountId,
        /// The permanently bound 256-bit artwork seed (BLAKE3-256).
        seed: [u8; 32],
        /// The block height at which reveal executed (`>= tok.reveal_height`).
        reveal_height: u64,
    },
    /// A drop-token spot pool was created (`spot.rs`).
    SpotPoolCreated {
        /// The drop asset paired with MINE.
        asset: SpotAsset,
        /// Total swap fee in basis points.
        fee_bps: u32,
        /// Share of `fee_bps` routed in MINE to the drop's holders.
        holder_fee_bps: u32,
    },
    /// Liquidity was added to a spot pool (`spot.rs`).
    SpotLiquidityAdded {
        /// The drop asset paired with MINE.
        asset: SpotAsset,
        /// The depositor.
        account: AccountId,
        /// Ordinary MINE deposited.
        mine: Amount,
        /// Dormant eligible drop tokens deposited.
        tokens: Amount,
        /// LP redemption shares minted.
        lp_minted: u128,
    },
    /// Liquidity was withdrawn from a spot pool (`spot.rs`).
    SpotLiquidityRemoved {
        /// The drop asset paired with MINE.
        asset: SpotAsset,
        /// The withdrawer.
        account: AccountId,
        /// Ordinary MINE returned.
        mine: Amount,
        /// Eligible drop tokens returned.
        tokens: Amount,
        /// LP redemption shares burned.
        lp_burned: u128,
    },
    /// Permissionless SPOT LP fee-share MINE rewards were claimed (`spot.rs`).
    SpotLpRewardsClaimed {
        /// The drop asset paired with MINE.
        asset: SpotAsset,
        /// The LP claimant.
        account: AccountId,
        /// Ordinary MINE rewards claimed.
        amount: Amount,
    },
    /// One spot pool's uniform-price batch cleared (`spot.rs`).
    SpotBatchCleared {
        /// The drop asset paired with MINE.
        asset: SpotAsset,
        /// Net MINE sold into the batch (after fees).
        mine_in: Amount,
        /// Drop tokens sold into the batch.
        token_in: Amount,
        /// Net MINE paid to sellers of drop tokens.
        mine_out: Amount,
        /// Drop tokens paid to buyers.
        token_out: Amount,
        /// MINE fees routed to the drop's holder pool.
        fee_holders: Amount,
        /// MINE fees retained in `mine_reserve` for LPs.
        fee_lp: Amount,
        /// Orders cleared.
        cleared: u32,
        /// Orders unmet (refunded or left resting).
        unmet: u32,
    },
    /// A PERP listing was admitted — its `PerpMarket` leaf written in the same transition —
    /// or a degraded listing passed a fresh admission and is back (PERP-PRODUCT §7.2, §6.5).
    PerpAdmitted {
        /// The pool the listing lives in.
        business: BusinessId,
        /// The listing's product id.
        product: ProductId,
    },
    /// A PERP position settled — by a close, a liquidation or the expiry drain — with the
    /// pool's `SettleActivity` in the same transition (PERP-PRODUCT §4.4).
    PerpSettled {
        /// The pool the listing lives in.
        business: BusinessId,
        /// The obligation that died with the position.
        obligation: u64,
        /// The listing.
        market: ProductId,
        /// The underlier contract the position was bound to.
        contract: u32,
        /// Long or short.
        side: crate::underlier::FillSide,
        /// The entry fill the position was opened at — carried over restructures, never
        /// repriced.
        entry: Amount,
        /// The price it settled at: the exit fill, the observed mark or the terminal fixing.
        exit: Amount,
        /// What `settle` returned to the account's account: stake plus win or less loss,
        /// net of accrued charges.
        returned: Amount,
    },
    /// The two reserved staking shares of a settled MEME fee (D-495).
    MemeFeesAccrued {
        /// To staked MEME book ownership.
        product: Amount,
        /// To staked MINE.
        mine: Amount,
    },
    /// The rule-bound market-maker rebalancing guard executed a counter-trend damping trade on a
    /// passive SPOT or NDF AMM (`mm_guard.rs`, D-307). Logged on CHAIN.
    MmGuardRebalanced {
        /// Which passive AMM venue was rebalanced (`Ndf` or `Spot(asset)`).
        venue: crate::mm_guard::MmVenue,
        /// Direction: `true` if the guard pushed the price UP (bought base/NDF Buy), `false` if DOWN.
        buy_base: bool,
        /// MINE notional deployed (spent on buy, or gross received on sell).
        mine_amount: Amount,
        /// Shares (NDF) or dormant drop tokens (SPOT) moved.
        token_amount: Amount,
        /// Venue live price immediately before the rebalance.
        price_before: Amount,
        /// Venue live price immediately after the rebalance.
        price_after: Amount,
        /// Rolling window anchor price the guard rebalanced toward.
        anchor_price: Amount,
        /// Cumulative MINE guard budget consumed in the current window after this trade.
        window_used: Amount,
        /// Published per-window MINE guard budget cap.
        window_budget: Amount,
        /// Whether an open PERP liquidation cluster sat within the proximity band.
        near_liquidation: bool,
    },
    /// Non-table book fee share burned (`Params::fee_burn_bps`, D-469 / MINE V2).
    FeeBurned {
        /// Which book burned the fee.
        source: FeeBurnSource,
        /// MINE permanently burned and added to `supply.burned`.
        amount: Amount,
    },
    /// A bridged external asset was burned for L1 withdrawal (D-505).
    BridgeBurned {
        /// The bridged asset burned.
        asset: AssetId,
        /// The on-chain account whose balance was burned.
        account: AccountId,
        /// Amount burned.
        amount: Amount,
        /// Target 32-byte L1 recipient address.
        l1_recipient: [u8; 32],
    },
    /// A claimant received MINE from the D-437 Hyperliquid-only bitset loss-claim airdrop.
    LossClaimed {
        /// Zero-based leaf/nullifier index claimed.
        index: u32,
        /// The recipient account.
        account: AccountId,
        /// MINE credited from the reserve.
        amount: Amount,
    },
    /// A claimant received MINE from the D-437 Season 1 1-year linear points-farming pool.
    Season1PointsClaimed {
        /// Zero-based leaf/nullifier index claimed.
        index: u32,
        /// The recipient account.
        account: AccountId,
        /// MINE credited from `RuleAccount::Season1Points`.
        amount: Amount,
    },
    /// An expired optional state object was swept by a keeper (D-505).
    ExpiredSwept {
        /// Optional object kind (`RSD_KIND_*`).
        kind: u8,
        /// Canonical object key bytes.
        key: Vec<u8>,
        /// Owner who received the 90% storage deposit refund.
        owner: AccountId,
        /// Keeper who received the 10% bounty.
        keeper: AccountId,
        /// Refund credited to `owner`.
        refund: Amount,
        /// Bounty credited to `keeper`.
        bounty: Amount,
    },
    /// A business-pool receipt was recorded and folded into `PoolLedger::receipts_commitment` (D-505).
    BizReceiptRecorded {
        /// The business pool.
        business: BusinessId,
        /// The product id.
        product: ProductId,
        /// The activity id.
        activity: u64,
        /// Amount recorded by the receipt.
        amount: Amount,
        /// Updated rolling SHA-256 commitment for this pool's receipts.
        commitment: [u8; 32],
    },
    /// A match rake attribution was recorded and folded into `PoolLedger::matches_commitment` (D-505).
    MatchRakeRecorded {
        /// The business pool.
        business: BusinessId,
        /// The product id.
        product: ProductId,
        /// The match id.
        match_id: u64,
        /// Participant account attributed.
        account: AccountId,
        /// Attributed rake share.
        attributed: Amount,
        /// Total match charged rake.
        charged: Amount,
        /// Updated rolling SHA-256 commitment for this pool's matches.
        commitment: [u8; 32],
    },
    /// The block's MEME curve batch cleared at one uniform buy price and one uniform sell price (D-505).
    MemeBatchCleared {
        /// Total gross MINE from cleared buys.
        mine_in: Amount,
        /// Total MEME from cleared sells.
        meme_in: Amount,
        /// Total net MINE paid to sellers.
        mine_out: Amount,
        /// Total MEME minted to buyers.
        meme_out: Amount,
        /// Total MINE fees earmarked for staked MEME book ownership.
        product_fees: Amount,
        /// Total MINE fees earmarked for staked MINE.
        mine_fees: Amount,
        /// Number of orders cleared.
        cleared: u32,
        /// Number of unmet orders refunded.
        unmet: u32,
    },
    /// Every fee routed 50/50 between the originating product's ve-stakers and MINE ve-stakers (D-495).
    FeeRouted {
        /// Originating product token (`StakeToken::Mine` routes 100% to MINE stakers).
        product: crate::types::StakeToken,
        /// Share placed in `product`'s pending fee bucket.
        product_share: Amount,
        /// Share placed in MINE's pending fee bucket.
        mine_share: Amount,
    },
    /// Tokens locked or added to a vote-escrow position (D-495).
    VeLocked {
        /// Account holding the lock.
        account: AccountId,
        /// Token locked.
        token: crate::types::StakeToken,
        /// Principal added in this transaction.
        amount: Amount,
        /// Unlock timestamp in milliseconds.
        unlock_ms: u64,
        /// Whether auto-extend at max term is engaged.
        auto_extend: bool,
    },
    /// Vote-escrow lock extended or auto-extend toggled (D-495).
    VeUpdated {
        /// Account holding the lock.
        account: AccountId,
        /// Token locked.
        token: crate::types::StakeToken,
        /// Updated unlock timestamp in milliseconds.
        unlock_ms: u64,
        /// Whether auto-extend at max term is engaged.
        auto_extend: bool,
    },
    /// Matured vote-escrow principal withdrawn back to owner (D-495).
    VeWithdrawn {
        /// Account withdrawing principal.
        account: AccountId,
        /// Token withdrawn.
        token: crate::types::StakeToken,
        /// Principal returned.
        amount: Amount,
    },
    /// Settled fee proceeds claimed from a vote-escrow position into liquid MINE (D-495).
    VeClaimed {
        /// Account claiming fees.
        account: AccountId,
        /// Token pool claimed from.
        token: crate::types::StakeToken,
        /// MINE credited to `account`.
        amount: Amount,
    },
    /// Epoch boundary fee distribution across eligible vote-escrow locks (D-495).
    VeEpochSettled {
        /// Token pool settled.
        token: crate::types::StakeToken,
        /// Epoch just closed (`epoch_boundary - 1`).
        epoch: u64,
        /// Whole MINE allocated to eligible positions' `claimable_mine`.
        distributed: Amount,
        /// Undistributed remainder kept in `pending_fees`.
        carried: Amount,
        /// Total eligible voting weight at the boundary.
        total_weight: u128,
    },
    /// Eligible product token transferred directly between accounts (D-496(c)).
    TokenTransferred {
        /// Token transferred.
        token: crate::types::StakeToken,
        /// Sender account.
        from: AccountId,
        /// Recipient account.
        to: AccountId,
        /// Amount moved.
        amount: Amount,
    },
    /// D-495 zero-burn fee waterfall routed fees across vault, depth rebates, and 50/50 stakers.
    FeeSplitRouted {
        /// Product venue that collected the fee.
        product: crate::fee_split::FeeProduct,
        /// Total gross fee collected.
        gross_fee: Amount,
        /// Published vault fee share credited to `RuleAccount::Liquidity`.
        vault_share: Amount,
        /// Two-sided depth maker rebate allocation (`<= 90%` of net fees).
        maker_rebate: Amount,
        /// 50% share of remaining fees for staked product token holders.
        product_stakers: Amount,
        /// 50% share of remaining fees for staked MINE holders.
        mine_stakers: Amount,
    },
    /// Shared protocol quoting vault was activated or updated.
    VaultConfigured {
        /// Published vault fee share in basis points.
        vault_fee_bps: u32,
        /// Published maker rebate share of net fees in basis points (`<= 9_000`).
        maker_rebate_bps: u32,
        /// Committed vault capital baseline.
        initial_capital: Amount,
    },
    /// A listed market was registered with its per-market protocol vault inventory caps.
    VaultMarketRegistered {
        /// Registered market.
        market: crate::quoting_vault::QuotedMarket,
        /// Hard MINE inventory cap.
        max_mine_inventory: Amount,
        /// Hard base/outcome inventory cap.
        max_base_inventory: Amount,
        /// Minimum standing quote size.
        min_quote_mine: Amount,
    },
    /// External MINE was added to the shared protocol quoting vault.
    VaultFunded {
        /// Funder account.
        account: AccountId,
        /// Ordinary MINE contributed.
        amount: Amount,
    },
    /// A contracted maker address was added or removed from the NDF VWAP exclusion set.
    ContractedMakerSet {
        /// Maker account.
        account: AccountId,
        /// Whether excluded from NDF VWAP.
        contracted: bool,
    },
    /// NDF VWAP settlement and open-interest guard settings were updated.
    NdfGuardConfigured {
        /// Whether daily VWAP settles on eligible SPOT prints.
        use_spot_vwap: bool,
        /// Published daily eligible MINE volume floor.
        daily_volume_floor_mine: Amount,
        /// Open-interest cap in basis points of trailing eligible spot volume.
        oi_cap_bps: u32,
        /// Rolling window length in days.
        trailing_window_days: u32,
    },
    /// An NDF day fell below the published eligible SPOT volume floor and was dropped from VWAP.
    FwdDayDropped {
        /// Forward day number dropped.
        day: u64,
        /// Eligible MINE volume recorded that day.
        eligible_volume: Amount,
        /// Published daily volume floor that was not met.
        floor: Amount,
    },
    /// A HIP-2 SPOT ladder rebuilt its 0.3% geometric grid (`>= 3s` refresh cadence).
    SpotLadderRefreshed {
        /// Drop asset paired with MINE.
        asset: SpotAsset,
        /// Anchor mid price at `PRICE_ONE` scale.
        anchor_price: Amount,
        /// Active bid levels funded by seeded quote MINE.
        bid_levels: u8,
        /// Active ask levels funded by escrowed base tokens.
        ask_levels: u8,
    },
    /// A trade executed against a HIP-2 SPOT ladder.
    SpotLadderTraded {
        /// Drop asset paired with MINE.
        asset: SpotAsset,
        /// Trader account.
        account: AccountId,
        /// Direction sold by trader.
        side: crate::types::SpotSide,
        /// Net MINE moved.
        mine_amount: Amount,
        /// Drop tokens moved.
        token_amount: Amount,
        /// Taker fee routed through the D-495 waterfall.
        fee: Amount,
    },
    /// An external maker placed, updated, or cancelled a resting SPOT quote.
    SpotQuoteUpdated {
        /// Drop asset paired with MINE.
        asset: SpotAsset,
        /// Maker account.
        maker: AccountId,
        /// Escrowed MINE on bid side.
        bid_mine: Amount,
        /// Bid limit price at `PRICE_ONE` scale.
        bid_price: Amount,
        /// Escrowed dormant tokens on ask side.
        ask_tokens: Amount,
        /// Ask limit price at `PRICE_ONE` scale.
        ask_price: Amount,
    },
    /// A taker crossed an external maker's resting SPOT quote.
    SpotQuoteFilled {
        /// Drop asset paired with MINE.
        asset: SpotAsset,
        /// Taker account.
        taker: AccountId,
        /// Resting maker account.
        maker: AccountId,
        /// Direction sold by taker.
        side: crate::types::SpotSide,
        /// MINE moved.
        mine_amount: Amount,
        /// Drop tokens moved.
        token_amount: Amount,
        /// Taker fee routed through the D-495 waterfall.
        fee: Amount,
    },
    /// Epoch two-sided depth maker rebates were distributed from net trading fees.
    MakerRebatesDistributed {
        /// Settled epoch number.
        epoch: u64,
        /// Total MINE paid to two-sided depth makers.
        total_paid: Amount,
        /// Number of makers paid.
        makers_paid: u32,
        /// Unallocated pool routed to stakers (never burned).
        unallocated_to_stakers: Amount,
    },
    /// A curated ODDS v1 house order-book market opened with vault quotes.
    OddsMarketOpened {
        /// Market identifier.
        market_id: u32,
        /// Last trading height.
        trade_until_height: u64,
        /// Hard resolution/void height.
        resolve_by_height: u64,
        /// Initial vault seed deployed from `RuleAccount::Liquidity`.
        vault_seed_mine: Amount,
    },
    /// On-chain standings for a dated ODDS v1 season were updated.
    OddsSeasonUpdated {
        /// Dated season identifier.
        season_id: u32,
        /// Team A cumulative score.
        team_a_score: u64,
        /// Team B cumulative score.
        team_b_score: u64,
        /// Whether standings are final.
        finalized: bool,
    },
    /// An order was placed and matched/rested on an ODDS v1 binary order book.
    OddsOrderPlaced {
        /// Market identifier.
        market_id: u32,
        /// Trader account.
        account: AccountId,
        /// Resting order id (`0` if fully filled).
        order_id: u64,
        /// Buy or Sell.
        side: crate::odds_book::OddsSide,
        /// Yes or No outcome share.
        outcome: crate::odds_book::OddsOutcome,
        /// Limit price in basis points.
        price_bps: u32,
        /// Shares filled immediately.
        filled_shares: Amount,
        /// Shares left resting on the order book.
        resting_shares: Amount,
        /// Taker fees routed via D-495 waterfall.
        fees: Amount,
    },
    /// A resting ODDS v1 order was cancelled.
    OddsOrderCancelled {
        /// Market identifier.
        market_id: u32,
        /// Order owner.
        account: AccountId,
        /// Cancelled order id.
        order_id: u64,
    },
    /// An ODDS v1 market resolved atomically from native chain state.
    OddsResolved {
        /// Market identifier.
        market_id: u32,
        /// Immutable outcome (`Yes`, `No`, or `Void`).
        resolution: crate::odds_book::OddsResolution,
        /// MINE returned to `RuleAccount::Liquidity` from vault orders and winning shares.
        vault_payout: Amount,
    },
    /// Winning or void shares were redeemed from a resolved ODDS v1 market.
    OddsClaimed {
        /// Market identifier.
        market_id: u32,
        /// Claiming account.
        account: AccountId,
        /// MINE paid out from market collateral escrow.
        payout: Amount,
    },
    /// Phase-1 Hybrid Design B fee routed across `grad_escrow`, `veMINE`, and `veDROP`.
    GradFeeEscrowed {
        /// Originating drop asset.
        asset: SpotAsset,
        /// MINE added to `grad_escrow_mine`.
        to_escrow: Amount,
        /// MINE routed to `veMINE`.
        to_vemine: Amount,
        /// MINE routed to `veDROP`.
        to_vedrop: Amount,
        /// Cumulative `grad_escrow_mine` after this routing step.
        escrow_total: Amount,
        /// Cumulative net ordinary-MINE fees routed through this drop.
        cum_net_fees: Amount,
    },
    /// A drop entered or advanced within the 4-Phase Drop Graduation state machine.
    GradAuctionOpened {
        /// Drop asset.
        asset: SpotAsset,
        /// Stage entered (`EarnOnly`, `AuctionCommit`, or `AuctionReveal`).
        stage: crate::graduation::GradStage,
        /// Active net-fee trigger threshold.
        f_trigger: Amount,
        /// Active reverse-auction budget `B`.
        budget: Amount,
    },
    /// A Phase-1 earner locked drop tokens and committed a sealed reverse-auction ask.
    GradAskCommitted {
        /// Drop asset.
        asset: SpotAsset,
        /// Seller account.
        account: AccountId,
        /// Locked DROP quantity.
        locked_qty: Amount,
    },
    /// A seller revealed a valid sealed reverse-auction ask.
    GradAskRevealed {
        /// Drop asset.
        asset: SpotAsset,
        /// Seller account.
        account: AccountId,
        /// Revealed ask price (`PRICE_ONE` scale).
        ask_price: Amount,
        /// Revealed quantity.
        qty: Amount,
    },
    /// Phase-3 uniform-price reverse Treasury auction cleared and seeded a protocol-owned `SpotPool`.
    GradAuctionCleared {
        /// Drop asset.
        asset: SpotAsset,
        /// Uniform marginal clearing price `P*`.
        clearing_price: Amount,
        /// Total DROP units `Q*` acquired and seeded into the AMM.
        tokens_acquired: Amount,
        /// Total MINE paid to winning earners (`<= B`).
        mine_paid: Amount,
        /// Matching MINE seeded into the `SpotPool`.
        amm_mine_seeded: Amount,
        /// Number of distinct winning earners.
        distinct_winners: u32,
        /// Exact integer HHI in basis points (`0..=10_000`).
        hhi_bps: u16,
    },
    /// A reverse auction failed a dispersion or depth gate and rolled safely back to `EarnOnly`.
    GradAuctionRolledOver {
        /// Drop asset.
        asset: SpotAsset,
        /// Updated net-fee trigger threshold (`+25%`).
        new_f_trigger: Amount,
        /// Cumulative rollover count for this drop.
        rollover_count: u32,
    },
    /// A canonical `07 MEME` ticker English auction opened (`meme_curve.rs`, D-435).
    MemeAuctionOpened {
        /// Normalized canonical ticker key (`2..=8` uppercase `[A-Z0-9]`).
        ticker: crate::meme_curve::TickerKey,
        /// Account that opened the auction and posted the opening bid.
        opener: AccountId,
        /// Opening bid locked in ordinary MINE wei.
        opening_bid: Amount,
        /// Initial deterministic close timestamp (`ms`).
        close_ms: u64,
    },
    /// A higher bid displaced the leader on an open canonical ticker auction (D-435).
    MemeAuctionBid {
        /// Normalized canonical ticker key.
        ticker: crate::meme_curve::TickerKey,
        /// New leading bidder.
        bidder: AccountId,
        /// New escrowed high bid in ordinary MINE wei.
        bid: Amount,
        /// Previous leading bidder refunded immediately in the same block.
        refunded_bidder: AccountId,
        /// Previous high bid refunded (`0` wei drift).
        refunded_amount: Amount,
        /// Updated deterministic close timestamp (`ms`), extended `+60s` on anti-snipe trigger.
        close_ms: u64,
    },
    /// A canonical ticker auction finalized atomically into its locked bonding curve (D-435).
    MemeAuctionFinalized {
        /// Normalized canonical ticker key.
        ticker: crate::meme_curve::TickerKey,
        /// Auction winner who received the opening curve tokens and `07 MEME` earn-first units.
        winner: AccountId,
        /// Winning auction bid in ordinary MINE wei.
        winning_bid: Amount,
        /// `5%` (`500 bps`) protocol fee routed into `BusinessId(6)` (`07 MEME`, `Hybrid Design B`).
        protocol_fee: Amount,
        /// `95%` base reserve locked atomically into the ticker's canonical bonding curve.
        curve_reserve: Amount,
        /// Canonical ticker tokens minted to the winner from the opening curve buy.
        opening_tokens: Amount,
    },
    /// One canonical ticker's in-block curve batch cleared at uniform buy/sell prices (D-435).
    MemeTickerBatchCleared {
        /// Normalized canonical ticker key.
        ticker: crate::meme_curve::TickerKey,
        /// Total gross MINE from cleared buys.
        mine_in: Amount,
        /// Total canonical ticker tokens from cleared sells.
        meme_in: Amount,
        /// Total net MINE paid to sellers.
        mine_out: Amount,
        /// Total canonical ticker tokens minted to buyers.
        meme_out: Amount,
        /// Total `1%` (`100 bps`) fees routed into `BusinessId(6)` (`07 MEME`).
        fees: Amount,
        /// Number of orders cleared.
        cleared: u32,
        /// Number of orders refunded unmet.
        unmet: u32,
    },
    /// A drop participation mint was clipped by a daily basis cap or TWAP mint cap (`R2`/`R10`).
    MintClipped {
        /// Account whose participation mint was clipped.
        account: AccountId,
        /// Drop asset (`SpotAsset::Edge` or `SpotAsset::Biz(b)`).
        drop: SpotAsset,
        /// Participation units requested before clipping.
        requested: Amount,
        /// Participation units actually minted after clipping (`< requested`).
        minted: Amount,
    },
}
