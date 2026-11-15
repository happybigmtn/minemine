//! American Roulette, 38 pockets (G2): a round of one draw, the engine's targets and payouts
//! (`mine-edge-rules`). The worked example of a single-draw game in `docs/build/HOUSE-API.md`.

use crate::draw::Draws;
use crate::games::{Bet, ROULETTE};
use crate::rules::{Entry, Game};
use mine_edge_rules::american_roulette::{Bet as Target, Pocket, Round as Spin};
use mine_edge_rules::law;
use mine_kernel::GameId;
use std::sync::OnceLock;

/// The engine's 159 targets, in its order: a bet's id is its place.
pub fn roster() -> &'static [Target] {
    static ROSTER: OnceLock<Vec<Target>> = OnceLock::new();
    ROSTER.get_or_init(Target::roster)
}

/// The target a bet id names, if any.
pub fn target(kind: u64) -> Option<Target> {
    roster().get(usize::try_from(kind).ok()?).copied()
}

/// The game.
pub struct Roulette;

impl Game for Roulette {
    fn id(&self) -> GameId {
        ROULETTE
    }

    fn name(&self) -> &'static str {
        "roulette"
    }

    fn catalogue(&self) -> Vec<Entry> {
        roster()
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let l = law::law(law::roulette_wager(*b)).expect("every vendored target has a law");
                Entry {
                    kind: i as u64,
                    label: b.label(),
                    mnemonic: b.mnemonic(),
                    wager: l.wager,
                    pays: u128::from(b.profit_ratio()),
                    ratio: None,
                    half_on_tie: false,
                    edge: l.edge,
                    removable: false,
                }
            })
            .collect()
    }

    /// The 38 pockets: index 0 to 36, then 37 for 00.
    fn outcomes(&self) -> Vec<Vec<u8>> {
        (0..38).map(|i| vec![i]).collect()
    }

    /// The pocket: draw 0 on 38.
    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        vec![draws.int(38) as u8]
    }

    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let [p] = outcome else { return None };
        if *p >= 38 {
            return None;
        }
        let spin = Spin {
            number: Pocket::from_index(*p),
        };
        bets.iter()
            .map(|b| {
                b.amount
                    .checked_mul(u128::from(spin.return_multiple(target(b.kind)?)))
            })
            .collect()
    }
}
