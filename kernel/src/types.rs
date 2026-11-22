//! The names the kernel uses for things: accounts, the two assets, tables, and the accounts that
//! belong to no key.

/// An account: the 32 bytes of the key that signs for it. The kernel never checks a signature; the
/// node does that before it orders a transaction (see `Tx`).
#[derive(Clone, Copy, Debug)]
pub struct AccountId(pub [u8; 32]);

impl AccountId {
    /// The key as two numbers, high half first. Comparing these is comparing the bytes in order.
    ///
    /// Equality and order are written on the two halves and not derived, because the derived
    /// forms compare byte by byte in a loop, and every loop a model checker meets must be
    /// unwound: with this, comparing two keys costs it two comparisons of numbers.
    #[inline]
    pub fn halves(&self) -> (u128, u128) {
        let b = &self.0;
        (
            u128::from_be_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12],
                b[13], b[14], b[15],
            ]),
            u128::from_be_bytes([
                b[16], b[17], b[18], b[19], b[20], b[21], b[22], b[23], b[24], b[25], b[26], b[27],
                b[28], b[29], b[30], b[31],
            ]),
        )
    }
}

impl PartialEq for AccountId {
    fn eq(&self, other: &AccountId) -> bool {
        self.halves() == other.halves()
    }
}

impl Eq for AccountId {}

impl PartialOrd for AccountId {
    fn partial_cmp(&self, other: &AccountId) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AccountId {
    fn cmp(&self, other: &AccountId) -> core::cmp::Ordering {
        self.halves().cmp(&other.halves())
    }
}

/// One of the two assets of incubation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Asset {
    /// MINE, the currency.
    Mine,
    /// The Ember, which ends at the Big Bang.
    Ember,
}

/// A side of the forward on MINE's launch price (GDD 9.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    /// Paid more the higher the contract settles.
    Buy,
    /// Paid more the lower it settles.
    Sell,
}

/// A table's number. The table layer chooses it; the kernel only requires that numbers rise.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TableId(pub u64);

/// A game's number in the catalogue. The kernel keeps it only to suspend a game that faulted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct GameId(pub u32);

/// A business pool's number (`docs/build/BUSINESS-POOL.md`). `kl<business>` prefixes every leaf
/// of its state, as `ko<game>` does the casino's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct BusinessId(pub u32);

/// Canonical, collision-free `BusinessId` registry (`AUD-02`, D-305 bankruptcy-remoteness).
///
/// Every protocol drop owns a distinct `BusinessId` so business pools, fee routing, and FIFO
/// claims queues never collide or share balance-sheet risk:
/// - `0 = EDGE` (reserved; lives in `house.rs`)
/// - `1 = PERP` (sole leveraged trading house, 35M MINE genesis backing)
/// - `2 = RAKE`
/// - `3 = MYTH`
/// - `4 = ART` (curated art holder pool, 0% studio cut)
pub mod business_ids {
    use super::BusinessId;

    /// Drop 02 EDGE (reserved; implemented directly in `house.rs`).
    pub const EDGE: BusinessId = BusinessId(0);
    /// Drop 04 PERP sole bankruptcy-remote leveraged trading house (D-307).
    pub const PERP: BusinessId = BusinessId(1);
    /// Drop 03 RAKE tournament/poker pool.
    pub const RAKE: BusinessId = BusinessId(2);
    /// Drop 05 MYTH TCG pool.
    pub const MYTH: BusinessId = BusinessId(3);
    /// Drop 06 ART curated generative art holder pool (0% studio cut).
    pub const ART: BusinessId = BusinessId(4);
}

/// Canonical business pool id for the PERP bankruptcy-remote house vault (D-307, `AUD-02`).
/// Active at genesis with 35,000,000 MINE backing and transferable PERP ownership units.
pub const PERP_BUSINESS_ID: BusinessId = business_ids::PERP;

/// A product's number inside a business pool's registry (spec §1.8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProductId(pub u32);

/// A drop token traded spot against MINE (`docs/build/TRADE-SPOT-MARKETS.md`, D-307).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SpotAsset {
    /// EDGE (Drop 02 house shares, `house_edge`).
    Edge,
    /// A business pool's ownership token (PERP = `BusinessId(1)`, RAKE = `BusinessId(2)`,
    /// MYTH = `BusinessId(3)`).
    Biz(BusinessId),
}

impl SpotAsset {
    /// Canonical PERP house ownership token paired with MINE (`PERP/MINE`, D-307).
    pub const PERP: SpotAsset = SpotAsset::Biz(PERP_BUSINESS_ID);
}

/// Direction of a spot market swap or limit order against MINE.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SpotSide {
    /// Sell ordinary MINE to buy the drop token.
    SellMine,
    /// Sell eligible drop tokens to receive ordinary MINE.
    SellToken,
}

/// Where a buy-in waits before it is seated: a tier's public lobby (`room` is zero) or a private
/// room at that tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Lobby {
    /// The index of the tier in `Params::tiers`. Tier zero is the lowest.
    pub tier: u8,
    /// Zero for the tier's public lobby, anything else for a private room.
    pub room: u64,
}

/// What kind of table a lobby seats, which decides what play there earns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableKind {
    /// The lowest tier's public tables, where project bots sit and bound MINE may be played.
    Lowest,
    /// A public tier above the lowest, seated by the chain's shuffle. Only here does play earn rake
    /// credits and Embers.
    Batched,
    /// A private room. It earns nothing but its payouts.
    Room,
}

impl Lobby {
    /// The kind of table this lobby seats.
    pub fn kind(&self) -> TableKind {
        if self.room != 0 {
            TableKind::Room
        } else if self.tier == 0 {
            TableKind::Lowest
        } else {
            TableKind::Batched
        }
    }
}

/// The accounts that belong to no key. Their MINE moves only as the rules say: it cannot be staked,
/// transferred or sold, because nothing can sign for it (GDD 9.9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RuleAccount {
    /// The pot for validators' places: 20% of the treasury's credit and 0.5% of every table pool,
    /// divided by place at each day's close.
    Places,
    /// What unfilled places would have been paid, stored.
    PlacesStore,
    /// The bench's 4%, stored.
    Bench,
    /// The 5% for evidence.
    Evidence,
    /// The 3% held back, with no use assigned; and what the treasury would have credited to the
    /// bot pool while the pool is inside its band (GDD 9.3, 9.9; proposed).
    HeldBack,
    /// The faucet and the daily light.
    Faucet,
    /// The bot pool: the one account that funds the house seats at every staked public table and
    /// receives what they win (GDD 9.3, "House seats, and the bot pool"; decisions 62, 64, 65
    /// and 69). It is credited the treasury's shares for funded seats and for project bots.
    Bots,
    /// The market's reserve, stored for the crossing.
    MarketReserve,
    /// The protocol's spot AMM liquidity: 1.0% (10M MINE) at genesis seeding EDGE/MINE,
    /// RAKE/MINE, MYTH/MINE and PERP/MINE (D-307), plus what remains of the pool after crossing.
    Liquidity,
    /// The investors' unvested share of the first block: 30% (300M) of all MINE at genesis
    /// (D-304 revised). Vests into `RuleAccount::InvestorsVested` in exact lockstep with checked
    /// public mining (`floor(investors_mine * supply.mined / mined_cap)`).
    Investors,
    /// The team's unvested share of the first block: 30% (300M) of all MINE at genesis
    /// (D-304 revised). Vests into `RuleAccount::TeamVested` in exact lockstep with checked
    /// public mining (`floor(team_mine * supply.mined / mined_cap)`).
    Team,
    /// The investors' vested share: credited from `RuleAccount::Investors` as each mining epoch
    /// finalises, matching the public mining curve (`floor(investors_mine * mined / mined_cap)`).
    InvestorsVested,
    /// The team's vested share: credited from `RuleAccount::Team` as each mining epoch finalises,
    /// matching the public mining curve (`floor(team_mine * mined / mined_cap)`).
    TeamVested,
    /// The rule-bound market-maker rebalancing guard: 0.5% (5M MINE) at genesis from the 10%
    /// market-making and liquidity bucket (D-307). May only trade counter-trend against SPOT or
    /// NDF pools within published deviation thresholds and per-window budget caps.
    MarketMaker,
}

impl RuleAccount {
    /// Every rule-bound account, in the order their balances are stored.
    pub const ALL: [RuleAccount; 14] = [
        RuleAccount::Places,
        RuleAccount::PlacesStore,
        RuleAccount::Bench,
        RuleAccount::Evidence,
        RuleAccount::HeldBack,
        RuleAccount::Faucet,
        RuleAccount::Bots,
        RuleAccount::MarketReserve,
        RuleAccount::Liquidity,
        RuleAccount::Investors,
        RuleAccount::Team,
        RuleAccount::InvestorsVested,
        RuleAccount::TeamVested,
        RuleAccount::MarketMaker,
    ];

    /// This account's position in `ALL`.
    pub fn index(self) -> usize {
        match self {
            RuleAccount::Places => 0,
            RuleAccount::PlacesStore => 1,
            RuleAccount::Bench => 2,
            RuleAccount::Evidence => 3,
            RuleAccount::HeldBack => 4,
            RuleAccount::Faucet => 5,
            RuleAccount::Bots => 6,
            RuleAccount::MarketReserve => 7,
            RuleAccount::Liquidity => 8,
            RuleAccount::Investors => 9,
            RuleAccount::Team => 10,
            RuleAccount::InvestorsVested => 11,
            RuleAccount::TeamVested => 12,
            RuleAccount::MarketMaker => 13,
        }
    }
}

/// Who a held buy-in came from, and so who a release or a payout goes back to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Payee {
    /// An ordinary account, playing for itself.
    Account(AccountId),
    /// A house seat: its buy-in came from the bot pool and what it is paid goes back there.
    Bots,
    /// A session key, named by the key: a release returns to its budget, a payout goes to its owner.
    Session(AccountId),
    /// A mandate, named by the agent's key: a release and a payout both return to its escrow.
    Mandate(AccountId),
}

/// Who holds a validator's place, for pay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceHolder {
    /// Nobody yet: its pay is stored.
    Empty,
    /// The project. It is paid for one place however many it holds.
    Project,
    /// An outside operator, paid to this account.
    Outsider(AccountId),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_compare_as_their_bytes_do() {
        let mut seed = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..20_000 {
            let mut a = [0u8; 32];
            let mut b = [0u8; 32];
            for i in 0..32 {
                a[i] = next() as u8;
                // Often equal up to a point, so that the order is decided late.
                b[i] = if (round % 33) > i { a[i] } else { next() as u8 };
            }
            assert_eq!(AccountId(a).cmp(&AccountId(b)), a.cmp(&b));
            assert_eq!(AccountId(a) == AccountId(b), a == b);
        }
    }
}

/// One who speaks for a whole account (`owners.rs`; `docs/build/WALLET.md`). The kernel checks no
/// signature and knows neither curve: the node verifies an owner's proof and hands the kernel
/// which owner it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// A plain ed25519 key: an agent's, an exported key, a secret phrase's.
    Key([u8; 32]),
    /// A passkey: a P-256 public key in its compressed form, checked by the node through a
    /// WebAuthn assertion. What it may sign at once is held to ceilings, because its prompt
    /// does not show what is signed.
    Passkey([u8; 33]),
}
