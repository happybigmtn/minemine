//! The skill tables on the chain: Roulette with lanterns, Dragon Tiger and Craps (GDD section 7),
//! Blackjack, and The Well (`well.rs`, `docs/games/next/the-well.md`), each a
//! [`mine_core::GameModule`] built on one shared kit (`kit.rs`, a port of
//! `app/platform/core/src/kit.ts`): a heat in three parts with a weighted finish, sparks and their
//! refill, sealed choices that open together, and a tie round for a paid place.
//!
//! The rules are the app's (`app/games/{roulette,dragon-tiger,craps}/src`), held to them by
//! `chain/conformance/tests/skill.rs`: the same inputs give the same events, states, views,
//! scores and payouts, byte for byte. Everything here is whole numbers: no float decides a
//! score, a pot or a place. `docs/build/CHAIN-TABLES.md` is the design.
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub mod blackjack;
pub mod craps;
pub mod double;
pub mod dragon_tiger;
pub mod hold_the_line;
pub mod house;
pub mod kit;
pub mod read;
pub mod roulette;
pub mod sprint;
pub mod well;

pub use blackjack::Blackjack;
pub use craps::Craps;
pub use dragon_tiger::DragonTiger;
pub use hold_the_line::HoldTheLine;
pub use roulette::Roulette;
pub use sprint::Sprint;
pub use well::Well;

use mine_core::{check_action, Action, GameModule, Seat};

/// What a seat's device seals for a round at a skill table: the shortest list of actions that
/// leaves the seat's choice and its sparks as `actions`, sent in order to the state the leaf
/// proves, would leave them. A device seals every tap of a round, a change of mind and an undo
/// among them; the engine is handed the list when the seals open, all at once, so the list is
/// the choice itself and once more for each spark on it.
///
/// Refused, with the game's own reason, when the newest action is one the engine would refuse:
/// the device then keeps what it had sealed. Earlier actions the engine would refuse are left out.
pub fn sealed_list<G: GameModule>(
    game: &G,
    state: &G::State,
    seat: Seat,
    actions: &[Action],
    kit_of: impl Fn(&G::State) -> &kit::Kit,
    action_of: impl Fn(&str) -> Option<Action>,
) -> Result<Vec<Action>, String> {
    let mut state = state.clone();
    let mut newest = Ok(());
    for action in actions {
        newest = match check_action(&game.legal(&state, seat), action) {
            Some(why) => Err(why),
            None => game
                .apply(&state, seat, action, 0)
                .map(|next| state = next)
                .map_err(|r| r.refused),
        };
    }
    newest?;
    let kit = kit_of(&state);
    let (Some(Some(key)), Some(&backed)) = (kit.choice.get(seat), kit.backed.get(seat)) else {
        return Ok(Vec::new());
    };
    Ok(action_of(key).map_or_else(Vec::new, |a| kit::back_with(a, backed)))
}
