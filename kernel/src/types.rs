//! The names the kernel uses for things: accounts, the two assets, tables, and the accounts that
//! belong to no key.

/// An account: the 32 bytes of the key that signs for it. The kernel never checks a signature; the
/// node does that before it orders a transaction (see `Tx`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountId(pub [u8; 32]);

/// One of the two assets of incubation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Asset {
    /// MINE, the currency.
    Mine,
    /// The Ember, which ends at the Big Bang.
    Ember,
}

/// A table's number. The table layer chooses it; the kernel only requires that numbers rise.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TableId(pub u64);

/// A game's number in the catalogue. The kernel keeps it only to suspend a game that faulted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GameId(pub u32);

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
    /// The 8% for funded seats, stored.
    FundedSeats,
    /// The 5% for evidence.
    Evidence,
    /// The 3% held back, with no use assigned.
    HeldBack,
    /// The faucet and the daily light.
    Faucet,
    /// The project bots' account.
    Bots,
    /// The market's reserve, stored for the crossing.
    MarketReserve,
    /// The protocol's liquidity after the last batch: what is left of the Ember pool's MINE, and the bank's.
    Liquidity,
}

impl RuleAccount {
    /// Every rule-bound account, in the order their balances are stored.
    pub const ALL: [RuleAccount; 10] = [
        RuleAccount::Places,
        RuleAccount::PlacesStore,
        RuleAccount::Bench,
        RuleAccount::FundedSeats,
        RuleAccount::Evidence,
        RuleAccount::HeldBack,
        RuleAccount::Faucet,
        RuleAccount::Bots,
        RuleAccount::MarketReserve,
        RuleAccount::Liquidity,
    ];

    /// This account's position in `ALL`.
    pub fn index(self) -> usize {
        match self {
            RuleAccount::Places => 0,
            RuleAccount::PlacesStore => 1,
            RuleAccount::Bench => 2,
            RuleAccount::FundedSeats => 3,
            RuleAccount::Evidence => 4,
            RuleAccount::HeldBack => 5,
            RuleAccount::Faucet => 6,
            RuleAccount::Bots => 7,
            RuleAccount::MarketReserve => 8,
            RuleAccount::Liquidity => 9,
        }
    }
}

/// Who a held buy-in came from, and so who a release or a payout goes back to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Payee {
    /// An ordinary account, playing for itself.
    Account(AccountId),
    /// The project bots' account.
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
