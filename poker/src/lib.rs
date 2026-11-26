//! `mine-poker`: the heads-up Hold'em hand for the Draupnir table layer (POKER-HEADSUP), and
//! its multiway sibling for rings of up to ten seats (`ring`, D-420).
//!
//! Two seats play one NLHE hand over `mine_poker_crypto`'s BLS12-381 ciphertexts: both post a
//! key share with a proof of possession, each shuffles and remasks the canonical deck in turn
//! (toy proofs while §3's qualification gate is open), decryption tokens open holes to their
//! owners and board/showdown cards to everyone, and the terminal state settles through
//! `TableInput::SettlePot` (`§6`). Everything the module keeps is public — card secrets and
//! permutations never enter `HandState` (`§5`), so replay cannot learn a hole card a seat
//! never showed.
#![forbid(unsafe_code)]

pub mod hand;
pub mod ring;
pub mod ring_rules;
pub mod rules;
pub mod state;
pub mod tx;

pub use hand::{PokerHu, ID, PITCH};
pub use ring::{PokerRing, PokerSix, PokerTen, RingState, ID_10 as RING_10_ID, ID_6 as RING_6_ID};
pub use state::{state_from_json, Cause, Context, HandState, Limits, Phase, Terminal};

/// The catalogue options for a heads-up hand (§4.5's provisional limits); `Game::heat`'s bind
/// hook fills `ctx` per table+hand.
pub fn options(act_ms: i64) -> mine_core::Json {
    mine_core::Json::obj([
        ("keyMs", mine_core::Json::from(30_000i64)),
        ("shuffleMs", mine_core::Json::from(180_000i64)),
        ("tokenMs", mine_core::Json::from(60_000i64)),
        ("actMs", mine_core::Json::from(act_ms.clamp(100, 300_000))),
        ("showMs", mine_core::Json::from(60_000i64)),
        ("callMax", mine_core::Json::from(65_536i64)),
    ])
}
