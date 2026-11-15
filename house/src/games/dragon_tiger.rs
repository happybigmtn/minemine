//! Dragon Tiger, with Tie and Suited Tie, the Adit's Mist: a round of one draw, two cards from a
//! fresh 8-deck shoe (G19), the engine's settlement (`mine-edge-rules`). The worked example of a
//! card game in `docs/build/HOUSE-API.md`.

use crate::draw::Draws;
use crate::games::{Bet, DRAGON_TIGER};
use crate::rules::{Entry, Game};
use mine_edge_rules::card::Card;
use mine_edge_rules::dragon_tiger::{self, Bet as Target, Round as Deal};
use mine_edge_rules::law;
use mine_kernel::GameId;

/// The bet ids. Suited Tie, the engine's fourth target, is offered since Mist (CASINO-GAMES.md
/// entry 11, which supersedes G20's list): its law is the engine's, 58/415.
pub mod dt {
    /// Dragon higher, 1:1, half back on a tie.
    pub const DRAGON: u64 = 1;
    /// Tiger higher, 1:1, half back on a tie.
    pub const TIGER: u64 = 2;
    /// Equal ranks, 11:1.
    pub const TIE: u64 = 3;
    /// Equal ranks and suits, 50:1.
    pub const SUITED_TIE: u64 = 4;
}

/// The decks in the shoe.
pub const DECKS: u16 = 8;

/// The target a bet id names, if any.
pub fn target(kind: u64) -> Option<Target> {
    match kind {
        dt::DRAGON => Some(Target::Dragon),
        dt::TIGER => Some(Target::Tiger),
        dt::TIE => Some(Target::Tie),
        dt::SUITED_TIE => Some(Target::SuitedTie),
        _ => None,
    }
}

/// The two cards an outcome's bytes name: Dragon's rank and suit, then Tiger's.
pub fn deal_of(outcome: &[u8]) -> Option<Deal> {
    let [a, s, b, t] = *outcome else { return None };
    let card =
        |rank: u8, suit: u8| ((1..=13).contains(&rank) && suit < 4).then_some(Card { rank, suit });
    Some(Deal {
        dragon: card(a, s)?,
        tiger: card(b, t)?,
    })
}

/// The game.
pub struct DragonTiger;

impl Game for DragonTiger {
    fn id(&self) -> GameId {
        DRAGON_TIGER
    }

    fn name(&self) -> &'static str {
        "dragon-tiger"
    }

    fn catalogue(&self) -> Vec<Entry> {
        [dt::DRAGON, dt::TIGER, dt::TIE, dt::SUITED_TIE]
            .into_iter()
            .filter_map(|kind| {
                let b = target(kind)?;
                let l =
                    law::law(law::dragon_tiger_wager(b)).expect("every vendored target has a law");
                Some(Entry {
                    kind,
                    label: b.name().to_string(),
                    mnemonic: b.mnemonic().to_string(),
                    wager: l.wager,
                    pays: b.win_multiple() - 1,
                    ratio: None,
                    half_on_tie: matches!(b, Target::Dragon | Target::Tiger),
                    edge: l.edge,
                    removable: false,
                })
            })
            .collect()
    }

    /// Dragon higher, Tiger higher, equal ranks of two suits, equal ranks of one suit.
    fn outcomes(&self) -> Vec<Vec<u8>> {
        vec![
            vec![2, 0, 1, 0],
            vec![1, 0, 2, 0],
            vec![1, 0, 1, 1],
            vec![1, 0, 1, 0],
        ]
    }

    /// Dragon's card, then Tiger's, the first two of a fresh shoe.
    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        let mut shown = Vec::new();
        let dragon = draws.card(DECKS, &mut shown);
        let tiger = draws.card(DECKS, &mut shown);
        vec![dragon.rank, dragon.suit, tiger.rank, tiger.suit]
    }

    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let deal = deal_of(outcome)?;
        bets.iter()
            .map(|b| {
                let t = target(b.kind)?;
                b.amount.checked_mul(t.win_multiple())?;
                Some(dragon_tiger::settlement(t, b.amount, deal).gross)
            })
            .collect()
    }
}
