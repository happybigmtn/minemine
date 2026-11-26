//! What a block hands the kernel: signed transactions already ordered, what the table layer and
//! the mining check decided, the block's time, and the random value the chain supplies.

use crate::num::Amount;
use crate::state::Instructions;
use crate::types::{
    AccountId, Asset, AssetId, BusinessId, GameId, Lobby, Owner, PlaceHolder, Side, SpotAsset,
    SpotSide, TableId,
};

/// Which key the node found a transaction signed by. The kernel checks no signature: the node
/// verifies it over bytes that name the chain, the account and, for a session key, the key, and
/// says here which it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signed {
    /// The ed25519 key the account is named by.
    Account,
    /// A session key, which must be in the account's ring (`keys.rs`).
    Session(AccountId),
    /// An owner, which must be one of the account's (`owners.rs`).
    Owner(Owner),
}

/// What a transaction that changes an account's session keys presents as its right to. Today
/// there is one kind, and it carries nothing: the transaction is signed by an owner of the
/// account, whose proof the node checked. A sign-in token checked by the node would be a second
/// variant with its verified claims (`docs/build/KEYS.md`, "Where another authoriser plugs in").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Authority {
    /// The signature of an owner of the account on this transaction.
    AccountKey,
}

/// The terms a session key is given (GDD 11, "Session keys").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyGrant {
    /// The key.
    pub key: AccountId,
    /// What it may sign, as bits of `keys::EVERY_SCOPE`.
    pub scope: u8,
    /// The most it may spend in a day of `Params::key_day_blocks` blocks.
    pub limit: Amount,
    /// The most it may tip in such a day.
    pub tips: Amount,
    /// The last height at which it may sign: after this block's, and at most
    /// `Params::key_life_blocks` ahead.
    pub expires: u64,
}

/// A transaction. The kernel does not check signatures and depends on no cryptography: the node
/// verifies the signer's signature over the transaction's bytes before it orders it, and hands the
/// kernel only transactions that passed. The kernel checks the nonce, so none can be replayed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tx {
    /// The account the transaction acts for. As `Item::Tx` the key it is named by signed; as
    /// `Item::Session` a session key of its ring did; as `Item::Owner` one of its owners.
    pub signer: AccountId,
    /// Must equal the next nonce in the state: the account's, or the session key's own.
    pub nonce: u64,
    /// What it asks for.
    pub body: TxBody,
}

/// Everything an account can ask of the kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TxBody {
    /// Register a custody account or act on one of its proposals.
    Custody(crate::custody::Call),
    /// Move MINE or Embers to another account. `tag` is free: a tip carries its heat's number.
    Transfer {
        /// The receiver.
        to: AccountId,
        /// The asset moved.
        asset: Asset,
        /// How much.
        amount: Amount,
        /// A label the kernel ignores.
        tag: u64,
    },
    /// Make a new account with a grant from the sender's own MINE, and record the sender as its inviter.
    Invite {
        /// The new account. It must not exist.
        to: AccountId,
        /// The grant.
        amount: Amount,
    },
    /// The faucet's grant of bound MINE: a first grant, or a daily light. Only the faucet's operator may send it.
    FaucetGrant {
        /// The receiver.
        to: AccountId,
        /// A daily light, not a first grant.
        daily: bool,
    },
    /// Enter a lobby: the tier's buy-in is held from this moment.
    Enter {
        /// The lobby.
        lobby: Lobby,
    },
    /// Leave a lobby before being seated: the buy-in is released in full.
    Leave {
        /// The lobby.
        lobby: Lobby,
    },
    /// Set a budget aside for a key that may only buy in: a session key, or a mandate when
    /// `agent_bps` is above zero.
    Delegate {
        /// The key delegated to.
        key: AccountId,
        /// The budget, taken from the sender and held.
        budget: Amount,
        /// The last epoch in which the key may buy in.
        expires_epoch: u64,
        /// The agent's share of a mandate's net gain, in basis points. Zero makes a session key.
        agent_bps: u16,
    },
    /// End a session key or a mandate and return what it holds. Its owner may at any time; anyone may once it has expired.
    Revoke {
        /// The delegated key.
        key: AccountId,
    },
    /// Stake MINE. `months` is zero during incubation outside the window.
    Stake {
        /// How much.
        amount: Amount,
        /// The term, where one may or must be named.
        months: u8,
    },
    /// Give notice to withdraw part of a stake. It stops earning now and returns after the notice.
    Unstake {
        /// How much.
        amount: Amount,
    },
    /// In the window, choose the term a stake will be locked for at the crossing.
    ChooseTerm {
        /// 1 to 48.
        months: u8,
    },
    /// After the crossing, extend a lock to this many months from today.
    ExtendLock {
        /// 1 to 48.
        months: u8,
    },
    /// Swap in this block's batch.
    Swap {
        /// The asset sold.
        sell: Asset,
        /// How much of it.
        amount: Amount,
        /// The least to accept in return. If the batch's price gives less, nothing moves.
        min_out: Amount,
    },
    /// Leave one swap to wait for a price. Its funds are held.
    SetWaiting {
        /// The asset sold.
        sell: Asset,
        /// How much of it.
        amount: Amount,
        /// The least to accept for the whole amount, which names the price.
        min_out: Amount,
        /// Whether MINE it buys is then staked.
        then_stake: bool,
    },
    /// Cancel the waiting swap and take its funds back.
    CancelWaiting,
    /// Set the account's standing instructions.
    Instruct(Instructions),
    /// Give a key the right to sign for this account on terms, or replace the terms of one that
    /// has it. Only the account's authoriser may.
    Authorise {
        /// The right presented.
        by: Authority,
        /// The key and its terms.
        grant: KeyGrant,
    },
    /// Take a session key's right away. Only the account's authoriser may.
    RevokeKey {
        /// The right presented.
        by: Authority,
        /// The session key.
        key: AccountId,
    },
    /// Ask for an owner to be added to the account. It is one after `Params::owner_wait_blocks`,
    /// unless an owner cancels first (`owners.rs`).
    AddOwner {
        /// The owner to add.
        owner: Owner,
    },
    /// Ask for an owner to be removed, after the same wait. Never the last one.
    RemoveOwner {
        /// The owner to remove.
        owner: Owner,
    },
    /// Drop the account's waiting change.
    CancelOwnerChange,
    /// Open a position in the forward (GDD 9.5): post MINE, which mints whole sets, and take
    /// shares of one side from them and from the maker's pool.
    FwdOpen {
        /// The side taken.
        side: Side,
        /// The MINE offered, fee included. What does not make a whole set is not taken.
        mine: Amount,
        /// The least shares to accept. If the pool gives fewer, nothing moves.
        least: Amount,
    },
    /// Close shares of a position: the pool takes some for shares of the other side, each pair
    /// is a set, and the sets' MINE comes back less the fee.
    FwdClose {
        /// The side closed.
        side: Side,
        /// How many shares.
        shares: Amount,
        /// The least MINE to accept. If the close gives less, nothing moves.
        least: Amount,
    },
    /// Take what the forward owes the account: a settled contract's payout, or the MINE between
    /// the floors after a step.
    FwdClaim,
    /// Have the forward pay another account what it owes it, into that account's own balance.
    /// Anyone may: nothing can be taken by it, and it clears a settled contract's record when a
    /// holder does not come back.
    FwdPayOut {
        /// The account paid.
        account: AccountId,
    },
    /// A book at a house table (GDD decision 144). The node makes this from a player's house bet
    /// once the house layer has checked the bets and quoted them, as it makes `Enter` from a
    /// buy-in; the same body sent bare is refused. The kernel admits it by A1 to A4, locks the
    /// stake and freezes the quote.
    HouseBet {
        /// The book's number, at least `HouseBank::next_round`.
        round: u64,
        /// The game.
        game: GameId,
        /// What the account stakes, all its bets together.
        stake: Amount,
        /// The most its stake may grow to by the player's later choices: `stake` for a round
        /// of one step.
        most_stake: Amount,
        /// The most profit the book can win over every path: its worst case, reserved now.
        max_profit: Amount,
        /// The expected cost C credited at acceptance, in whole units, rounded down; zero for a
        /// book that earns no EDGE.
        cost: Amount,
        /// The rest of C, in 10^-18 of a unit, rounded down.
        cost_frac: u128,
        /// Whether any bet's top return is above 100 times its stake: A1 at 0.5%.
        long: bool,
        /// The shared round it joins, by the number of its first book (this book's own number
        /// for the first), or none.
        shared: Option<u64>,
        /// For a book of a shared round, what it returns on each outcome of its game's one draw,
        /// its stake included, in the game's order of outcomes: the kernel sums these over the
        /// books it accepts and works the round's exposure out from them. Empty for a book alone.
        returns: Vec<Amount>,
        /// What it pays its game's jackpot pool on top of the stake: exactly the pool's feed of
        /// the stake, or zero at a game with no pool.
        feed: Amount,
        /// The hand it joins (Ridge: a shooter's hand), by the number of the hand's first book,
        /// or none. A1 and its long-shot rule judge the hand as one exposure: the books of one
        /// hand watch the same rolls.
        hand: Option<u64>,
    },
    /// Give ordinary MINE to the Hearth (`hearth.rs`). General lane.
    HearthGive {
        /// How much.
        amount: Amount,
    },
    /// Take from the Hearth what the account may: while it is down against the house on the
    /// day, at most the expected cost it paid that day, less what it took (`hearth.rs`). General
    /// lane.
    HearthTake,
    /// Leave light for the day's close (`hearth.rs`): ordinary MINE given to the pool the next
    /// close shares over the accounts whose day was truly against the house. General lane.
    HearthLeave {
        /// How much.
        amount: Amount,
    },
    /// Take the MINE the reward index has accrued to the account's EDGE. It runs in the general
    /// lane with the account's allowance (the claim finding of `docs/build/CASINO-GRILL.md`).
    HouseClaim,
    /// Ask for a session key on any terms a key may have, to be authorised after the same wait:
    /// how an owner that signs by a prompt grants more than a prompt may grant at once.
    AuthoriseLater {
        /// The key and its terms. Its expiry counts from the height it is authorised at.
        grant: KeyGrant,
    },
    /// Take the MINE a business pool's reward index accrued to the account's units
    /// (`docs/build/BUSINESS-POOL.md` §5; `HouseClaim` generalised). General lane.
    PoolClaim {
        /// The pool.
        business: BusinessId,
    },
    /// Take a business pool's funded claim (spec §2.2): MINE the pool owes the account and has
    /// already set aside in `claims_unpaid`.
    PoolCollect {
        /// The pool.
        business: BusinessId,
        /// The claim's number.
        claim: u64,
    },
    /// Grant MINE into a business pool's backing: only the manifest's `authority.funder` may
    /// (spec §6.1). `allocation` and `backing` grow by `amount`.
    PoolFund {
        /// The pool.
        business: BusinessId,
        /// How much.
        amount: Amount,
    },
    /// A PERP position verb (`docs/build/PERP-PRODUCT.md` §2): open, increase, reduce or
    /// close a leveraged position on one of the product's listings. The margin it commits is
    /// escrowed by the listing's business pool; every price the verb consumes is the
    /// underlier's own mark or fixing. General lane.
    Perp {
        /// What it asks.
        call: crate::perp::PerpUserCall,
    },
    /// Permissionlessly push an accrued business-pool payable to its frozen custody owner
    /// (`docs/build/RAKE.md` D4, D-224 K8; `FwdPayOut` pattern).
    PoolPayPayable {
        /// The pool.
        business: BusinessId,
        /// The payee reference whose accrued balance is drained.
        payee: crate::biz::PayeeRef,
    },
    /// Voluntary ordinary MINE contribution into the EDGE house backing (`vault::Vault::fund`).
    /// Pays any queued claims in strict FIFO order first; works even during wind-down or retirement.
    HouseFund {
        /// How much ordinary MINE to contribute.
        amount: Amount,
    },
    /// Voluntary ordinary MINE contribution into the NDF house backing (`vault::Vault::fund`).
    /// Pays any queued NDF claims in strict FIFO order first; works even during wind-down or retirement.
    FwdFund {
        /// How much ordinary MINE to contribute.
        amount: Amount,
    },
    /// Open a house-backed NDF obligation: locks `margin` in escrow and reserves `max_profit`
    /// up front against the NDF house vault's exposure caps (`docs/build/BANKRUPTCY-REMOTE.md`).
    FwdHouseOpen {
        /// Obligation number, at least `Forward::next_obligation`.
        id: u64,
        /// Direction of the position.
        side: Side,
        /// Isolated margin locked from the signer's ordinary MINE.
        margin: Amount,
        /// Worst-case profit above margin, frozen and reserved up front.
        max_profit: Amount,
    },
    /// Mint `count` (`1..=4`) editions from a curated ART bonding curve in this block's uniform
    /// batch (`docs/design/ART-VERTICAL.md` §4.2).
    ArtMint {
        /// The curated release id.
        release: u32,
        /// Number of editions to mint (`1..=4`).
        count: u8,
        /// Maximum gross MINE to spend (slippage guard; surplus refunded on clearing).
        max_cost: Amount,
    },
    /// Permanently burn an owned, live, unlisted ART edition back to the curve reserve in this
    /// block's uniform batch.
    ArtBurn {
        /// The curated release id.
        release: u32,
        /// The edition serial to retire permanently.
        serial: u32,
        /// Minimum net MINE proceeds acceptable (slippage guard).
        min_proceeds: Amount,
    },
    /// Transfer an owned, live, unlisted ART edition directly to `to`.
    ArtTransfer {
        /// The curated release id.
        release: u32,
        /// The edition serial.
        serial: u32,
        /// The recipient account.
        to: AccountId,
    },
    /// List an owned, live ART edition for P2P sale at fixed ask price `ask` (100-block cooldown).
    ArtList {
        /// The curated release id.
        release: u32,
        /// The edition serial.
        serial: u32,
        /// Fixed ask price in MINE.
        ask: Amount,
    },
    /// List an owned, live ART edition for P2P sale at `current_curve_sell_bid(release) + premium`
    /// (100-block cooldown; effective ask updates automatically as the bonding curve moves).
    ArtListCurvePlus {
        /// The curated release id.
        release: u32,
        /// The edition serial.
        serial: u32,
        /// Non-negative premium above live curve sell-back bid in MINE.
        premium: Amount,
    },
    /// Cancel an active P2P listing on an owned ART edition.
    ArtUnlist {
        /// The curated release id.
        release: u32,
        /// The edition serial.
        serial: u32,
    },
    /// Submit a P2P buy bid for a listed ART edition in this block's once-per-block clearing batch.
    ArtBuy {
        /// The curated release id.
        release: u32,
        /// The edition serial.
        serial: u32,
        /// Maximum MINE bid locked in escrow (second-price surplus refunded on clearing).
        max_price: Amount,
    },
    /// Deposit MINE and eligible drop tokens into a spot pool (`spot.rs`).
    SpotAddLiquidity {
        /// The drop token paired with MINE.
        asset: SpotAsset,
        /// Maximum ordinary MINE to deposit.
        mine_amount: Amount,
        /// Maximum eligible drop-token units to deposit.
        token_amount: Amount,
        /// Minimum LP redemption shares to accept.
        min_lp: u128,
    },
    /// Burn LP redemption shares to withdraw pro-rata MINE and drop tokens (`spot.rs`).
    SpotRemoveLiquidity {
        /// The drop token paired with MINE.
        asset: SpotAsset,
        /// LP shares to burn.
        lp_shares: u128,
        /// Minimum MINE to receive.
        min_mine: Amount,
        /// Minimum drop-token units to receive.
        min_token: Amount,
    },
    /// Queue a spot swap in this block's uniform-price batch (`spot.rs`).
    SpotSwap {
        /// The drop token paired with MINE.
        asset: SpotAsset,
        /// Whether selling MINE or selling the drop token.
        side: SpotSide,
        /// Exact input amount to sell.
        amount: Amount,
        /// Minimum net output accepted; if unmet, the swap refunds whole.
        min_out: Amount,
    },
    /// Leave a resting limit order on a spot pool (`spot.rs`).
    SpotSetLimit {
        /// The drop token paired with MINE.
        asset: SpotAsset,
        /// Whether selling MINE or selling the drop token.
        side: SpotSide,
        /// Exact input amount escrowed.
        amount: Amount,
        /// Minimum net output accepted when triggered.
        min_out: Amount,
    },
    /// Cancel a resting limit order on a spot pool and return its escrowed funds whole (`spot.rs`).
    SpotCancelLimit {
        /// The drop token paired with MINE.
        asset: SpotAsset,
    },
    /// Claim accrued permissionless LP fee-share MINE rewards on a spot pool (`spot.rs`).
    SpotClaimLpRewards {
        /// The drop token paired with MINE.
        asset: SpotAsset,
    },
    /// Trade MINE against the genesis MEME curve.
    MemeSwap {
        /// Buy with MINE or sell MEME.
        side: Side,
        /// Exact amount paid, in the input asset's smallest unit.
        amount: Amount,
        /// Minimum net output.
        min_out: Amount,
    },
    /// Permissionlessly reveal a committed ART edition once `height >= tok.reveal_height` (`AUD-03`).
    ArtReveal {
        /// The curated release id.
        release: u32,
        /// The edition serial.
        serial: u32,
    },
    /// Transfer a unified `AssetId` (`AssetId::MINE` delegates to native MINE transfer;
    /// bridged/external assets move in `State::external_balances` when the bridge is active, D-505).
    TransferAsset {
        /// The unified asset identifier.
        asset: AssetId,
        /// Recipient account.
        to: AccountId,
        /// Amount to transfer.
        amount: Amount,
    },
    /// Burn a bridged external asset for L1 withdrawal (refused with `BridgeDisabled` while
    /// bridge is paused or disabled, D-505).
    BridgeBurn {
        /// The bridged asset to burn (e.g. `AssetId::USDC`).
        asset: AssetId,
        /// Amount to burn.
        amount: Amount,
        /// Target 32-byte L1 recipient address.
        l1_recipient: [u8; 32],
    },
    /// Claim an allocation from the D-497 bitset loss-claim airdrop via SHA-256 Merkle proof.
    ClaimLossAirdrop {
        /// Zero-based leaf index in the airdrop Merkle tree (also the bitset nullifier index).
        index: u32,
        /// Claimed MINE amount committed in the Merkle leaf.
        amount: Amount,
        /// Verified pre-genesis external trading volume committed in the Merkle leaf (R9).
        verified_volume: Amount,
        /// Verified pre-genesis external net loss committed in the Merkle leaf (R9).
        verified_loss: Amount,
        /// Merkle authentication path from leaf to `LossClaimConfig::merkle_root`.
        proof: Vec<[u8; 32]>,
    },
    /// Permissionlessly sweep an expired optional state object (`s.height >= dep.expires_height`),
    /// refunding 90% of its storage deposit to the owner and paying 10% as keeper bounty (D-505).
    SweepExpired {
        /// Optional object kind (`RSD_KIND_*`).
        kind: u8,
        /// Canonical key bytes identifying the optional object.
        key: Vec<u8>,
    },
    /// Lock MINE or a product token in the unified vote-escrow module for 1..=`max_months` (D-495).
    VeLock {
        /// Token to lock (`Mine` or a product token).
        token: crate::types::StakeToken,
        /// Amount to lock.
        amount: Amount,
        /// Lock length in 30-day months (`1..=60`). Ignored and set to `max_months` when `auto_extend` is true.
        months: u8,
        /// Whether to hold the lock continuously at `max_months` with full weight until switched off.
        auto_extend: bool,
    },
    /// Extend an existing non-auto-extending vote-escrow lock to `months` from block time (D-495).
    VeExtend {
        /// Token pool of the lock.
        token: crate::types::StakeToken,
        /// New lock length in 30-day months (`1..=60`), never shortening the current unlock time.
        months: u8,
    },
    /// Engage or disengage `auto_extend` on an existing vote-escrow lock (D-495).
    VeSetAutoExtend {
        /// Token pool of the lock.
        token: crate::types::StakeToken,
        /// `true` to hold at `max_months`; `false` to begin the 60-month countdown from this block.
        enabled: bool,
    },
    /// Withdraw principal from an expired vote-escrow lock (D-495). Early unlock is impossible.
    VeWithdraw {
        /// Token pool of the lock.
        token: crate::types::StakeToken,
    },
    /// Claim accrued MINE fees from a vote-escrow lock without touching principal or expiry (D-495).
    VeClaim {
        /// Token pool of the lock.
        token: crate::types::StakeToken,
    },
    /// Transfer eligible, unstaked product tokens to another account (D-496(c)).
    TransferToken {
        /// Product token to transfer (`Mine` is refused; use `Transfer`).
        token: crate::types::StakeToken,
        /// Recipient account.
        to: AccountId,
        /// Amount of eligible tokens to transfer.
        amount: Amount,
    },
    /// Voluntary top-up of ordinary MINE into the shared protocol quoting vault (`quoting_vault.rs`).
    VaultFund {
        /// MINE to add to `RuleAccount::Liquidity` and `quoting_vault.initial_capital`.
        amount: Amount,
    },
    /// Execute an immediate trade against a HIP-2 SPOT ladder (`quoting_vault.rs`).
    SpotLadderTrade {
        /// The drop token paired with MINE.
        asset: SpotAsset,
        /// Whether spending MINE (`SellMine`) or selling drop tokens (`SellToken`).
        side: SpotSide,
        /// Exact input amount (gross MINE or drop tokens).
        amount: Amount,
        /// Minimum net output accepted.
        min_out: Amount,
    },
    /// Post or replace an external maker's resting two-sided SPOT quote (`quoting_vault.rs`).
    SpotSetQuote {
        /// The drop token paired with MINE.
        asset: SpotAsset,
        /// Escrowed MINE backing the bid side (`0` for ask-only).
        bid_mine: Amount,
        /// Bid limit price in MINE per token at `PRICE_ONE` scale.
        bid_price: Amount,
        /// Escrowed dormant tokens backing the ask side (`0` for bid-only).
        ask_tokens: Amount,
        /// Ask limit price in MINE per token at `PRICE_ONE` scale.
        ask_price: Amount,
    },
    /// Cancel an external maker's resting SPOT quote and refund escrowed assets (`quoting_vault.rs`).
    SpotCancelQuote {
        /// The drop token paired with MINE.
        asset: SpotAsset,
    },
    /// Cross an external maker's resting SPOT quote, producing an eligible SPOT print (`quoting_vault.rs`).
    SpotTakeQuote {
        /// The drop token paired with MINE.
        asset: SpotAsset,
        /// The resting maker's account.
        maker: AccountId,
        /// Whether spending MINE (`SellMine`) or selling drop tokens (`SellToken`).
        side: SpotSide,
        /// Exact input amount.
        amount: Amount,
        /// Minimum net output accepted.
        min_out: Amount,
    },
    /// Place a limit order on an ODDS v1 binary order book (`odds_book.rs`).
    OddsPlaceOrder {
        /// Market identifier.
        market_id: u32,
        /// Buy or Sell.
        side: crate::odds_book::OddsSide,
        /// Yes or No outcome share.
        outcome: crate::odds_book::OddsOutcome,
        /// Limit price in basis points (`1..=9_999`).
        price_bps: u32,
        /// Share quantity (`10^18` = 1 MINE max payout).
        shares: Amount,
    },
    /// Cancel a resting limit order on an ODDS v1 order book (`odds_book.rs`).
    OddsCancelOrder {
        /// Market identifier.
        market_id: u32,
        /// Order identifier.
        order_id: u64,
    },
    /// Redeem winning or void shares from a resolved ODDS v1 market (`odds_book.rs`).
    OddsClaim {
        /// Market identifier.
        market_id: u32,
    },
    /// Commit a sealed reverse-auction ask in Phase 3 of Drop Graduation (`graduation.rs`).
    GradCommitAsk {
        /// Drop asset being graduated.
        asset: SpotAsset,
        /// Domain-separated SHA-256 commitment (`graduation::ask_commit_hash`).
        commit_hash: [u8; 32],
        /// Eligible DROP units locked into auction escrow.
        lock_qty: Amount,
    },
    /// Reveal a previously committed reverse-auction ask (`graduation.rs`).
    GradRevealAsk {
        /// Drop asset being graduated.
        asset: SpotAsset,
        /// Ask price in MINE per drop unit (`PRICE_ONE` scale).
        ask_price: Amount,
        /// Exact committed DROP quantity.
        qty: Amount,
        /// 32-byte commitment salt.
        salt: [u8; 32],
    },
    /// Open a canonical `07 MEME` English ticker auction with ordinary MINE (`meme_curve.rs`, D-435).
    MemeOpenAuction {
        /// Raw ASCII ticker (`2..=8` `[A-Za-z0-9]`), normalized to uppercase canonical form.
        ticker: String,
        /// Opening bid in ordinary MINE wei (`>= 5 MINE`).
        opening_bid_wei: Amount,
    },
    /// Place a higher ordinary-MINE bid on an open canonical ticker auction (`meme_curve.rs`, D-435).
    MemeBid {
        /// Canonical ticker name (`2..=8` ASCII alphanumeric).
        ticker: String,
        /// New high bid in ordinary MINE wei (`>= +5%` and `>= +1 MINE` over current high).
        bid_wei: Amount,
    },
    /// Permissionlessly finalize an expired canonical ticker auction into its locked bonding curve
    /// (`meme_curve.rs`, D-435).
    MemeFinalizeAuction {
        /// Canonical ticker name (`2..=8` ASCII alphanumeric).
        ticker: String,
    },
    /// Buy or sell a canonical ticker on its locked `meme_curve.rs` bonding curve (`1%` fee to
    /// `07 MEME` `Hybrid Design B`, D-435).
    MemeTickerSwap {
        /// Canonical ticker name (`2..=8` ASCII alphanumeric).
        ticker: String,
        /// Buy with ordinary MINE or sell canonical ticker tokens.
        side: Side,
        /// Exact input amount escrowed into this block's uniform clearing batch.
        amount: Amount,
        /// Minimum net output accepted; unmet orders refund whole.
        min_out: Amount,
    },
    /// Claim an allocation from the D-437 Season 1 1-year linear points-farming pool
    /// (`RuleAccount::Season1Points`) via SHA-256 Merkle proof.
    ClaimSeason1Points {
        /// Zero-based leaf index in the Season 1 points Merkle tree (also the bitset nullifier index).
        index: u32,
        /// Claimed MINE amount committed in the Merkle leaf.
        amount: Amount,
        /// Merkle authentication path from leaf to `Season1PointsState::merkle_root`.
        proof: Vec<[u8; 32]>,
    },
}

/// What the table layer asks of the kernel. It can name a lobby, a seat key and a table, and it can
/// divide a table's pool among that table's seats by position. It cannot name an account to pay,
/// an amount outside a pool, or anything else: this type is the wall (GDD 10.2, invariant 5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TableInput {
    /// Seat held buy-ins at a new table.
    Open {
        /// The table's number, at least `State::next_table`.
        table: TableId,
        /// The game it plays.
        game: GameId,
        /// The lobby its seats come from.
        lobby: Lobby,
        /// The keys seated, each with a buy-in held in that lobby.
        seats: Vec<AccountId>,
        /// Whether the table's buy-ins may go back in full: a sweep, a gap or a fault with no
        /// completed round returns them. A game whose state can hold private information (poker)
        /// opens non-refundable: its only terminal input is `SettlePot` (POKER-HEADSUP §6).
        refundable: bool,
    },
    /// Release a held buy-in in full: three ticks passed without a seat.
    Release {
        /// The lobby.
        lobby: Lobby,
        /// The key whose buy-in is released.
        key: AccountId,
    },
    /// The heat ended: divide the pool. `split[i]` is what seat `i` is paid.
    Settle {
        /// The table.
        table: TableId,
        /// One amount for each seat. They must add up to the pool less the rake, less at most the allowed dust.
        split: Vec<Amount>,
    },
    /// A poker hand ended (POKER-HEADSUP §6): the pool is divided as the game says, but the rake
    /// is charged on `pot` — the chips that changed hands — not on the whole pool. `pot: 0` is
    /// the full-return case (`rake_of(0)` is nothing).
    SettlePot {
        /// The table.
        table: TableId,
        /// The raked base: the committed chips of both seats after unmatched bets returned.
        pot: Amount,
        /// One amount for each seat: its uncommitted stack plus its share of the pot after rake.
        /// They must add up to the pool less `rake_of(pot)`, less at most the allowed dust.
        split: Vec<Amount>,
        /// The attributable-rake ledger: `rake_by_seat[i]` is the rake charged against seat `i`'s
        /// record, contribution-weighted within the pot. Must sum exactly to the charged rake.
        rake_by_seat: Vec<Amount>,
    },
    /// The game faulted. With standings, the pool is divided by them, as at the last completed
    /// round; with none, every buy-in is returned in full. Either way the game is suspended.
    Fault {
        /// The table.
        table: TableId,
        /// The division by the last standings, if a round was completed.
        standings: Option<Vec<Amount>>,
    },
    /// A house book is decided: `returned` is its gross return, the stake included. It can be
    /// no more than the stake and the frozen maximum profit, and it can pay only the account that
    /// bet. The stake comes back first; profit is paid from house cash, and what cash cannot pay
    /// waits in the queue.
    HouseSettle {
        /// The round.
        round: u64,
        /// What the book returns, the stake included.
        returned: Amount,
        /// The draw for its game's jackpot pool, for a book that fed one.
        jackpot: Option<JackpotDraw>,
    },
    /// A game's jackpot pool takes its terms from the game's rules module: once, for good.
    HousePool {
        /// The game.
        game: GameId,
        /// Its terms.
        terms: crate::state::PoolTerms,
    },
    /// A game that ended (its flag off, no book of it open) pays its jackpot pool out by the
    /// pool's rule. It names a game and a draw, never an account.
    HousePoolEnd {
        /// The game.
        game: GameId,
        /// For an end by draw, the house layer's draw below the last players' weight
        /// (`jackpot::end_weight`), from the seed of a view after the end was due.
        pick: Amount,
    },
    /// A player's signed choice in an open house round adds to its stake (a double, a split):
    /// the amount is locked from that round's own account, ordinary MINE, up to the book's frozen
    /// `most_stake`. It names a round, never an account.
    HouseRaise {
        /// The round.
        round: u64,
        /// What it adds.
        amount: Amount,
        /// The session key that signed the choice, whose day and terms the raise counts
        /// against now; none for the account's own signature.
        key: Option<AccountId>,
    },
    /// A step of an open house round was drawn: an outcome of it now exists, so it is never
    /// returned whole, and the expected cost of what is at risk at the next step is credited.
    HouseStep {
        /// The round.
        round: u64,
        /// C credited, whole units; at most the round's stake.
        cost: Amount,
        /// The rest, in 10^-18 of a unit.
        cost_frac: u128,
    },
    /// A house book is returned whole before its chance was used: the stake to the account; it
    /// issues no EDGE.
    HouseReturn {
        /// The round.
        round: u64,
    },
    /// A business pool's settlement layer acts (`docs/build/BUSINESS-POOL.md` §4): a product's
    /// handler opens an obligation, settles one, records revenue, or gives a stake back. The
    /// call names a pool and what it asks; the pool's gates and frozen terms do the refusing.
    Pool {
        /// The pool.
        business: BusinessId,
        /// What it asks.
        call: crate::biz::PoolCall,
    },
    /// Settle an open house-backed NDF obligation (`docs/build/BANKRUPTCY-REMOTE.md`).
    /// Returns `returned.min(margin)` immediately; losses drain the FIFO queue and unpaid profit
    /// queues FIFO.
    FwdHouseSettle {
        /// The obligation number.
        id: u64,
        /// Gross return to the trader, margin included (at most `margin + max_profit`).
        returned: Amount,
    },
}

/// The house layer's draw for a settling book's jackpot pool (`jackpot.rs`), from the round's
/// seed through the chain's draw interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JackpotDraw {
    /// The pool's balance the house layer drew against: the kernel refuses any other.
    pub at: Amount,
    /// Uniform on `[0, ceiling - at)`; the book wins below the part of its feed that goes to the
    /// pool. Zero when the win is certain.
    pub draw: u128,
    /// Whether the round's outcome lights the pool by its game's rule: then it wins outright.
    pub lit: bool,
}

/// One account's valid shares in a closed hour, as the mining check found them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MinerShare {
    /// The account.
    pub account: AccountId,
    /// Bit `m` is set if the account's piece of work for minute `m` counts.
    pub minutes: u64,
}

/// The closing of one mining epoch: who did which minutes' work. The mining check (the claim, the
/// lot and the three proofs) is the mining layer's; the schedule and the crediting are the kernel's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MiningClose {
    /// The epoch closed.
    pub epoch: u64,
    /// The shares, in strictly rising order of account.
    pub shares: Vec<MinerShare>,
}

/// A minute closed: the accounts that did its piece of work, as the mining layer has them. Each is
/// credited one equal share of the minute's pool, provisional until the hour's check
/// (GDD 9.1, "Crediting"; decisions 68 and 71).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinuteShares {
    /// The epoch the minute belongs to: not yet final, and not in the future.
    pub epoch: u64,
    /// The minute of the epoch, from zero. It has closed, and has not landed before.
    pub minute: u8,
    /// The accounts, in strictly rising order: one share an account a minute.
    pub accounts: Vec<AccountId>,
}

/// The hour's check, as the mining layer found it: the hour is made final. Every account credited
/// in the hour and not named here is void, whether its check failed or never arrived
/// (GDD 9.1, "The claim and the check"; 10.7, invariant 3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HourCheck {
    /// The epoch checked: the close of the second hour after it has come.
    pub epoch: u64,
    /// The accounts whose check passed, in strictly rising order.
    pub passed: Vec<AccountId>,
}

/// A new account's first check passed (GDD decision 138): the mining layer verified, by its proof,
/// the whole piece of the first minute the account was credited for. The account's waiting shares
/// land as they would have had it passed a check before, provisional until their hour's check,
/// and from then on its shares land as their minutes close (decision 68).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirstCheck {
    /// The account. It has never passed a check, and has been credited at most
    /// `mining::FIRST_CHECK_MINUTES` minutes, all of them waiting.
    pub account: AccountId,
}

/// What the chain's own rules ask of the kernel. The node raises these; no account can.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChainInput {
    /// The Big Bang is announced for an epoch at least the notice ahead.
    AnnounceBigBang {
        /// The epoch of the last batch.
        epoch: u64,
    },
    /// Who holds a validator's place, for pay.
    SetPlace {
        /// The place, below `Params::target_places`.
        index: u8,
        /// Its holder.
        holder: PlaceHolder,
    },
    /// The node checked evidence (two finality certificates for one height) and names who posted it.
    Evidence {
        /// Who is paid the bounty.
        reporter: AccountId,
    },
    /// A release of the binary carries a repaired game: it may be seated again.
    GameReleased {
        /// The game.
        game: GameId,
    },
    /// The team switches a casino game on or off (`docs/build/CASINO-SPEC.md`, G24): the node
    /// raises it from a release of the binary, as it raises `GameReleased`. A game switched off
    /// takes no new book; its open books settle as they would have.
    HouseGame {
        /// The casino game, `house::CASINO_FIRST` and up.
        game: GameId,
        /// On or off.
        on: bool,
    },
    /// A parameter that may change on notice is announced to change (GDD 10.6). The node raises it
    /// from a release of the binary; the kernel holds it to the notice and to what may change.
    Notice {
        /// What changes.
        change: Change,
        /// The epoch from which it holds, at least the change's notice ahead.
        epoch: u64,
    },
    /// An exact notice approved by the chain's on-chain admin quorum.
    AdminNotice {
        /// What changes.
        change: Change,
        /// Activation epoch for a parameter change.
        epoch: u64,
        /// Use the emergency lead time for a rules upgrade.
        emergency: bool,
    },
    /// Cancel an exact admin notice with the same quorum used to schedule it.
    CancelAdminNotice {
        /// The scheduled change.
        change: Change,
        /// The scheduled activation epoch for a parameter change.
        epoch: u64,
    },
    /// A business pool's declared authority acts (`docs/build/BUSINESS-POOL.md` §6): propose,
    /// qualify, activate, amend, run its lifecycle and its products, grant backing, close
    /// periods, retire. The kernel checks only what the manifest declares — the authority
    /// record itself is not kernel-checkable, as `HouseGame`'s raiser is not.
    PoolAdmin {
        /// The pool.
        business: BusinessId,
        /// What it asks.
        call: Box<crate::biz::PoolAdmin>,
    },
    /// Irreversibly begin winding down the EDGE house (`Active -> WindingDown`): stops all new
    /// books while allowing open rounds to settle and queued claims to drain FIFO.
    HouseWindDown,
    /// Irreversibly retire the EDGE house (`WindingDown -> Retired`) once all open rounds have
    /// settled. Allowed even with unpaid queued claims, which stay payable FIFO.
    HouseRetire,
    /// Irreversibly begin winding down the NDF house (`Active -> WindingDown`): stops new opens
    /// and bank/depth risk while closes, claims, settlements, and FIFO queue drains keep running.
    FwdWindDown,
    /// Irreversibly retire the NDF house (`WindingDown -> Retired`) once no contract or
    /// house obligation remains open. Allowed even with unpaid queued claims.
    FwdRetire,
    /// Curated ART governance administration (`art.rs`): admit curated releases or pause/resume
    /// primary minting.
    ArtAdmin {
        /// The administration call.
        call: crate::art::ArtAdmin,
    },
    /// Open a drop-token spot market paired with ordinary MINE (`docs/build/TRADE-SPOT-MARKETS.md`).
    /// Per-trade studio_cut_bps is hardcoded to 0; `holder_fee_bps <= fee_bps <= spot::MAX_FEE_BPS`.
    SpotCreatePool {
        /// The drop token traded against MINE.
        asset: SpotAsset,
        /// Total swap fee in basis points.
        fee_bps: u32,
        /// Share of `fee_bps` routed in MINE to the drop's holders (remainder stays for LPs).
        holder_fee_bps: u32,
    },
    /// The PERP product's authority surface (`docs/build/PERP-PRODUCT.md` §7.2): admit a
    /// leveraged listing through the underlier's admission battery, or re-admit a degraded
    /// one. The kernel checks the gates; who raised the item is not kernel-checkable, as for
    /// `PoolAdmin`.
    Perp {
        /// What it asks.
        call: Box<crate::perp::PerpCall>,
    },
    /// Open the MEME curve at genesis with zero funded reserves.
    MemeLaunch,
    /// Rule-bound market-maker rebalancing trade on a SPOT or NDF passive AMM (`mm_guard.rs`, D-307).
    /// Enforces published deviation thresholds, counter-trend direction, cooldown, per-trade cap,
    /// and per-window budget cap.
    MmRebalance {
        /// The passive AMM venue to rebalance.
        venue: crate::mm_guard::MmVenue,
        /// Maximum MINE to deploy in this rebalancing step (clamped to published caps).
        max_mine: Amount,
    },
    /// Activate or update the shared protocol quoting vault and D-495 fee waterfall (`quoting_vault.rs`).
    VaultConfigure {
        /// Published vault fee share taken before the 50/50 staker split (`<= 5_000` bps).
        vault_fee_bps: u32,
        /// Published maker rebate share of net fees (`<= 9_000` bps, scored on two-sided depth).
        maker_rebate_bps: u32,
    },
    /// Register a listed market with its hard per-market protocol vault inventory caps (`quoting_vault.rs`).
    VaultRegisterMarket {
        /// Market being admitted for protocol vault quoting.
        market: crate::quoting_vault::QuotedMarket,
        /// Hard ceiling on MINE deployed by the vault in this market.
        max_mine_inventory: Amount,
        /// Hard ceiling on base tokens or outcome shares held by the vault.
        max_base_inventory: Amount,
        /// Minimum standing quote size required for listing.
        min_quote_mine: Amount,
    },
    /// Add or remove a contracted market-maker address excluded from NDF VWAP (`quoting_vault.rs`).
    VaultSetContractedMaker {
        /// Maker account address.
        account: AccountId,
        /// Whether this account is a contracted maker excluded from NDF VWAP.
        contracted: bool,
    },
    /// Configure and seed a HIP-2-style SPOT ladder on a 0.3% grid (`quoting_vault.rs`).
    SpotConfigureLadder {
        /// Drop asset traded against MINE.
        asset: SpotAsset,
        /// Initial anchor mid price at `PRICE_ONE` scale.
        anchor_price: Amount,
        /// Base token size per rung.
        order_size_base: Amount,
        /// Rungs per side (`1..=16`).
        levels_per_side: u8,
        /// Refresh cadence in milliseconds (`>= 3_000`).
        refresh_ms: u64,
        /// Taker fee in basis points (`<= 500`).
        fee_bps: u32,
        /// Quote MINE deployed from `RuleAccount::Liquidity` under the per-market cap.
        seed_mine: Amount,
    },
    /// Configure NDF VWAP settlement on eligible SPOT prints, daily volume floor, and OI cap.
    NdfConfigureGuard {
        /// Settle NDF daily VWAP strictly from eligible SPOT prints (vault and contracted makers excluded).
        use_spot_vwap: bool,
        /// Published daily eligible MINE volume floor; days under this floor are dropped.
        daily_volume_floor_mine: Amount,
        /// Open-interest cap in basis points of trailing eligible spot volume.
        oi_cap_bps: u32,
        /// Rolling window length in days for trailing eligible spot volume.
        trailing_window_days: u32,
    },
    /// Open one curated ODDS v1 house order-book market resolved from native chain state (`odds_book.rs`).
    OddsOpenMarket {
        /// Unique market id (`1..=20` for the genesis slate).
        id: u32,
        /// Native on-chain resolution source (no oracle).
        source: crate::odds_book::OddsSource,
        /// Last block height accepting orders.
        trade_until_height: u64,
        /// Hard deadline height after which an unresolved market voids.
        resolve_by_height: u64,
        /// Taker fee in basis points (`<= 500`), routed via D-495 zero-burn waterfall.
        taker_fee_bps: u32,
        /// Initial MINE deployed from `RuleAccount::Liquidity` to seed two-sided vault quotes.
        vault_seed_mine: Amount,
    },
    /// Update on-chain standings for a dated ODDS v1 season market (`odds_book.rs`).
    OddsUpdateSeason {
        /// Dated season identifier.
        season_id: u32,
        /// Team A cumulative score.
        team_a_score: u64,
        /// Team B cumulative score.
        team_b_score: u64,
        /// Whether the season standings are final.
        finalized: bool,
    },
    /// One-time timelocked installation of the D-497 loss-claim Merkle airdrop config when not
    /// provided at genesis.
    InstallLossClaim {
        /// Loss-claim Merkle root, pool cap, expiry height, and eligibility bounds.
        config: crate::state::LossClaimConfig,
    },
    /// Register an experimental drop for 4-Phase Drop Graduation (`graduation.rs`).
    GradRegisterDrop {
        /// Drop asset to enroll in Phase-1 earn-only graduation.
        asset: SpotAsset,
        /// Parameter tier (`Micro`, `Standard`, or `Flagship`).
        tier: crate::graduation::GradTier,
    },
    /// Install or publish a new epoch Merkle root for the D-437 Season 1 linear points-farming pool.
    InstallSeason1Points {
        /// Season 1 points Merkle root, epoch, launch timestamp, and pool cap.
        config: crate::state::Season1PointsState,
    },
}

/// The parameters that can change on notice, and nothing else can (GDD 10.6). The swap fee is not
/// here: it is fixed through incubation. The ladder, the grants, the bank's trade and the day's
/// Embers move by formula and are not here either.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// First grants in a day. Seven days' notice.
    FirstGrantsADay(u32),
    /// Daily lights in a day. Seven days' notice.
    DailyLightsADay(u32),
    /// What the house seats may lose in a day, in the first era. Seven days' notice.
    BotsDailyBudget(Amount),
    /// The split of the unburned rake between validators' places and stakers, in basis points of
    /// the pool. The two must add up to what they did: the rake and its burn are frozen. Thirty days.
    RakeSplit {
        /// To validators' places.
        places_bps: u32,
        /// To stakers.
        stakers_bps: u32,
    },
    /// What a rake credit keeps each day, in parts per billion. Thirty days.
    CreditKeepPpb(u64),
    /// The most the play boost adds, in basis points of the stake. Thirty days.
    BoostExtraBps(u32),
    /// Schedule a height-gated kernel rules upgrade (`docs/build/UPGRADES.md`). Sets
    /// `State::pending_upgrade` when accepted; activates at `height`.
    RulesUpgrade {
        /// Target rules version (strictly greater than the active `State::rules_version`).
        rules_version: u32,
        /// Exact block height at which `rules_version` activates (`> State::height`).
        height: u64,
    },
}

/// One item of a block, in the order the block gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// A transaction signed by its account's own key.
    Tx(Tx),
    /// A transaction signed by a session key of the account it acts for.
    Session {
        /// The session key.
        key: AccountId,
        /// The transaction. Its nonce is the session key's.
        tx: Tx,
    },
    /// A transaction signed by an owner of the account it acts for, as the node verified
    /// (`owners.rs`).
    Owner {
        /// The owner whose proof the node checked.
        by: Owner,
        /// The account that owner names by itself: an ed25519 key's own bytes, a passkey's hash.
        /// The kernel does no hashing; the node says. An account that has written no owners is
        /// owned by the one whose home it is.
        home: AccountId,
        /// The transaction. Its nonce is the account's.
        tx: Tx,
    },
    /// A decision of the table layer.
    Table(TableInput),
    /// A whole mining epoch in one item: every minute's accounts, with every check passed. It is
    /// `Minute` for each minute followed by `Check`, for an hour none of whose minutes has landed.
    Mining(MiningClose),
    /// A minute closed: its shares land.
    Minute(MinuteShares),
    /// The hour's check: the hour is made final.
    Check(HourCheck),
    /// A new account's first check passed: its waiting shares land.
    FirstCheck(FirstCheck),
    /// A decision of the chain's own rules.
    Chain(ChainInput),
}

/// The hour's mining beacon, in the block where it lands (GDD 11A).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Beacon {
    /// The epoch it belongs to.
    pub epoch: u64,
    /// Its 32 bytes. The kernel reads disjoint bytes for each draw and does no hashing of its own.
    pub value: [u8; 32],
}

/// Everything `apply` is given for one block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockInputs {
    /// The block's height: one more than the state's.
    pub height: u64,
    /// The block's time in milliseconds, not before the state's.
    pub time_ms: u64,
    /// The hour's beacon, if it lands in this block.
    pub beacon: Option<Beacon>,
    /// The block's draw: 32 bytes nobody could choose, and nobody knew when the block before
    /// was built. The forward's bank draws its trade from it (`forward.rs`). The node derives
    /// it by a domain-separated hash of the chain's id, the forward's contract, the bank's
    /// period and the seed of the consensus view this block builds on (the kernel does no
    /// hashing). All zero where the chain supplies none: the bank then does not trade.
    pub seed: [u8; 32],
    /// The block's items, in order.
    pub items: Vec<Item>,
}
