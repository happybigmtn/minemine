//! What a block did, and why an item was refused. Effects are for the node, the gateway and the
//! checks; nothing in the kernel reads them back.

use crate::num::Amount;
use crate::types::{AccountId, Asset, BusinessId, GameId, ProductId, Side, SpotAsset, TableId};

/// Why the kernel refused something. A refusal changes nothing but, for a transaction whose nonce
/// was right, the signer's nonce and allowance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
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
    /// An ART edition was listed for fixed-price P2P sale.
    ArtListed {
        /// The release id.
        release_id: u32,
        /// The edition serial.
        serial: u32,
        /// The listing seller.
        seller: AccountId,
        /// The fixed ask price in MINE.
        ask: Amount,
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
        /// Total secondary fee (`artist_fee + pool_fee`).
        total_fee: Amount,
        /// Artist royalty accrued to frozen `K8` payable.
        artist_fee: Amount,
        /// Platform fee routed to the ART Business Pool (`BusinessId(4)`) vault.
        pool_fee: Amount,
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
        /// Share of `fee_bps` routed in MINE to the drop's holders (0% studio cut).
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
        /// MINE fees routed to the drop's holder pool (0% studio cut).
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
}
