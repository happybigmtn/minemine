//! Baccarat, the Adit's Zenith: a round of one draw, Player's and Banker's cards from a fresh
//! 8-deck shoe (G19) by the engine's third-card rule, settled by the engine's commission-shoe
//! payouts (`mine-edge-rules`'s `baccarat`). Each card is drawn as the rule calls it, so a
//! third card that is never dealt is never drawn. The pairs are the Adit's twins.
//!
//! Beside the engine's five bets, Zenith's own two **sky bets** (MECHANICS 3.6;
//! `docs/build/par/zenith.md`, "The sky bets"), settled on the same hand by [`sky`]: OVER THE TOP,
//! a side's running total reaching ten as a card is added (21:25), and ZENITH, the winner winning
//! on a natural nine (23:5).

use crate::draw::Draws;
use crate::games::{Bet, BACCARAT};
use crate::rules::{Entry, Game};
use mine_edge_rules::baccarat::{self, Bet as Target, Card, Hand, Winner, DECKS};
use mine_edge_rules::law::{Frac, Law, Net};
use mine_kernel::GameId;

/// The bet ids.
pub mod bc {
    /// Player nearer nine, 1:1; a tie pushes.
    pub const PLAYER: u64 = 1;
    /// Banker nearer nine, 19:20; a tie pushes.
    pub const BANKER: u64 = 2;
    /// Equal totals, 8:1.
    pub const TIE: u64 = 3;
    /// Player's first two stones of one rank (the engine's Player Pair), 11:1.
    pub const PLAYER_TWIN: u64 = 4;
    /// Banker's first two stones of one rank (the engine's Banker Pair), 11:1.
    pub const BANKER_TWIN: u64 = 5;
    /// A side's running total reaches ten or more as a card is added, 21:25 (returns x1.84).
    pub const OVER_THE_TOP: u64 = 6;
    /// The winner wins with nine on its first two cards, 23:5 (returns x5.6).
    pub const ZENITH: u64 = 7;
}

/// The sky a hand shows, worked out from its cards alone: what the two sky bets settle on, and
/// what the page stages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sky {
    /// Player's card (0, 1 or 2, in its own order) at which its running total of values, without
    /// the modulo, first reached ten: the body passing the keystone. `None`: it never did.
    pub player: Option<u8>,
    /// Banker's, the same.
    pub banker: Option<u8>,
    /// The winner won with nine on its first two cards.
    pub zenith: bool,
}

impl Sky {
    /// Some side passed the keystone: OVER THE TOP wins.
    pub fn over(&self) -> bool {
        self.player.is_some() || self.banker.is_some()
    }
}

/// The card at which a side's running total first reaches ten, if it does.
fn keystone(cards: &[Card]) -> Option<u8> {
    let mut run = 0u8;
    cards.iter().zip(0u8..).find_map(|(c, i)| {
        run += c.value();
        (run >= 10).then_some(i)
    })
}

/// A hand's sky.
pub fn sky(h: &Hand) -> Sky {
    let nine = |cards: &[Card]| baccarat::score(&cards[..2]) == 9;
    Sky {
        player: keystone(&h.player),
        banker: keystone(&h.banker),
        zenith: match h.winner {
            Winner::Player => nine(&h.player),
            Winner::Banker => nine(&h.banker),
            Winner::Tie => false,
        },
    }
}

/// A sky bet's payout `n:d`; `None` for any other kind.
fn sky_pays(kind: u64) -> Option<(u128, u128)> {
    match kind {
        bc::OVER_THE_TOP => Some((21, 25)),
        bc::ZENITH => Some((23, 5)),
        _ => None,
    }
}

/// Whether a sky bet wins on a hand's sky.
fn sky_wins(kind: u64, s: &Sky) -> bool {
    match kind {
        bc::OVER_THE_TOP => s.over(),
        _ => s.zenith,
    }
}

const fn f(num: u128, den: u128) -> Frac {
    Frac { num, den }
}

const fn n(num: i128, den: u128) -> Net {
    Net { num, den }
}

/// The sky bets' laws: each net per unit and its exact chance, from the enumeration of every run
/// of six ranks of a fresh shoe through the rule (`tests/par_zenith.rs` holds them to it).
pub const LAWS: &[Law] = &[
    Law {
        wager: "zenith.over_the_top",
        edge: f(1_116_933_941, 40_424_416_695),
        max_profit: 1,
        outcomes: &[
            (f(87_683_609_912, 185_952_316_797), n(-1, 1)),
            (f(98_268_706_885, 185_952_316_797), n(21, 25)),
        ],
    },
    Law {
        wager: "zenith.zenith",
        edge: f(2_474_863, 65_889_135),
        max_profit: 5,
        outcomes: &[
            (f(76_391_221, 92_244_789), n(-1, 1)),
            (f(15_853_568, 92_244_789), n(23, 5)),
        ],
    },
];

/// The law of a sky bet's par row.
pub fn law(wager: &str) -> Option<&'static Law> {
    LAWS.iter().find(|l| l.wager == wager)
}

/// The target a bet id names, if any.
pub fn target(kind: u64) -> Option<Target> {
    match kind {
        bc::PLAYER => Some(Target::Player),
        bc::BANKER => Some(Target::Banker),
        bc::TIE => Some(Target::Tie),
        bc::PLAYER_TWIN => Some(Target::PlayerPair),
        bc::BANKER_TWIN => Some(Target::BankerPair),
        _ => None,
    }
}

/// The Adit's label and short name of a target.
fn names(t: Target) -> (&'static str, &'static str) {
    match t {
        Target::Player => ("Player", "p"),
        Target::Banker => ("Banker", "b"),
        Target::Tie => ("Tie", "t"),
        Target::PlayerPair => ("Player Twin", "pt"),
        Target::BankerPair => ("Banker Twin", "bt"),
    }
}

/// An outcome's twelve bytes: Player's three cards, then Banker's, each rank then suit, a card
/// not dealt as `0, 0`.
pub fn outcome_of(h: &Hand) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    for side in [&h.player, &h.banker] {
        for i in 0..3 {
            match side.get(i) {
                Some(c) => out.extend([c.rank, c.suit]),
                None => out.extend([0, 0]),
            }
        }
    }
    out
}

/// The hand an outcome's bytes name, if it is one the rule can deal: the cards are dealt again in
/// the rule's order and every one must be used, and none left over.
pub fn hand_of(outcome: &[u8]) -> Option<Hand> {
    let b: &[u8; 12] = outcome.try_into().ok()?;
    let card = |i: usize| -> Option<Option<Card>> {
        let (rank, suit) = (b[2 * i], b[2 * i + 1]);
        match (rank, suit) {
            (0, 0) => Some(None),
            (1..=13, 0..=3) => Some(Some(Card { rank, suit })),
            _ => None,
        }
    };
    let p: Vec<Option<Card>> = (0..3).map(card).collect::<Option<_>>()?;
    let k: Vec<Option<Card>> = (3..6).map(card).collect::<Option<_>>()?;
    let (p1, p2, b1, b2) = (p[0]?, p[1]?, k[0]?, k[1]?);
    let mut order = vec![p1, b1, p2, b2];
    order.extend(p[2]);
    order.extend(k[2]);
    let n = order.len();
    let mut it = order.into_iter();
    let h = baccarat::deal(&mut it).ok()?;
    let used = h.player.len() + h.banker.len();
    (used == n && h.player.len() == 2 + usize::from(p[2].is_some())).then_some(h)
}

/// The game.
pub struct Zenith;

impl Game for Zenith {
    fn id(&self) -> GameId {
        BACCARAT
    }

    fn name(&self) -> &'static str {
        "baccarat"
    }

    fn catalogue(&self) -> Vec<Entry> {
        [
            bc::PLAYER,
            bc::BANKER,
            bc::TIE,
            bc::PLAYER_TWIN,
            bc::BANKER_TWIN,
        ]
        .into_iter()
        .filter_map(|kind| {
            let t = target(kind)?;
            let l = baccarat::law(t.wager()).expect("every vendored target has a law");
            let (label, mnemonic) = names(t);
            let (n, d) = t.ratio();
            debug_assert!(d == 1 || t == Target::Banker);
            Some(Entry {
                kind,
                label: label.to_string(),
                mnemonic: mnemonic.to_string(),
                wager: l.wager,
                // The most a unit wins, rounded up: Banker's 19:20 is held as 1.
                pays: n.div_ceil(d),
                ratio: (t == Target::Banker).then_some((19, 20)),
                half_on_tie: false,
                edge: l.edge,
                removable: false,
            })
        })
        .chain(
            [
                (bc::OVER_THE_TOP, "Over the Top", "ot", &LAWS[0]),
                (bc::ZENITH, "Zenith", "z", &LAWS[1]),
            ]
            .map(|(kind, label, mnemonic, l)| {
                let (n, d) = sky_pays(kind).expect("a sky bet");
                Entry {
                    kind,
                    label: label.to_string(),
                    mnemonic: mnemonic.to_string(),
                    wager: l.wager,
                    pays: n.div_ceil(d),
                    ratio: Some((n, d)),
                    half_on_tie: false,
                    edge: l.edge,
                    removable: false,
                }
            }),
        )
        .collect()
    }

    /// One hand of each class a book's return depends on: who wins (Player, Banker, a tie), whether
    /// Player's first two are twins and whether Banker's are, whether a side passes the keystone and
    /// whether the winner won on a natural nine. The first twelve are the classes of the five
    /// bets alone, as they were; the twenty after them are the sky's. `tests/par_zenith.rs` holds
    /// these 32 to every class the enumeration of the shoe reaches. Each is four cards, dealt
    /// Player, Banker, Player, Banker, with no third card.
    fn outcomes(&self) -> Vec<Vec<u8>> {
        const RUNS: [[u8; 4]; 32] = [
            [9, 2, 10, 3],
            [4, 2, 4, 3],
            [9, 2, 10, 2],
            [4, 2, 4, 2],
            [2, 9, 3, 10],
            [2, 4, 3, 4],
            [2, 9, 2, 10],
            [2, 4, 2, 4],
            [4, 3, 3, 4],
            [9, 3, 9, 5],
            [3, 9, 5, 9],
            [4, 9, 4, 9],
            // Under the keystone, no natural nine: Player, Banker, a tie, by twins.
            [1, 1, 6, 5],
            [1, 1, 7, 1],
            [1, 1, 2, 7],
            [1, 1, 1, 7],
            [1, 3, 5, 3],
            [3, 1, 3, 5],
            [3, 3, 3, 3],
            // Over the top, no natural nine.
            [1, 1, 7, 9],
            [1, 5, 7, 5],
            [4, 1, 4, 9],
            [4, 5, 4, 5],
            [1, 1, 9, 7],
            [1, 4, 9, 4],
            [3, 8, 3, 9],
            [1, 9, 1, 9],
            [1, 7, 5, 9],
            // Over the top, the winner on a natural nine.
            [1, 1, 8, 9],
            [1, 5, 8, 5],
            [1, 1, 9, 8],
            [5, 1, 5, 8],
        ];
        RUNS.iter()
            .map(|r| {
                let mut it = r.iter().enumerate().map(|(i, &rank)| Card {
                    rank,
                    suit: (i % 2) as u8,
                });
                outcome_of(&baccarat::deal(&mut it).expect("four cards and no draw"))
            })
            .collect()
    }

    /// Player, Banker, Player, Banker, then each third card only if the rule calls it, each
    /// from what is left of a fresh shoe.
    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        let mut shown = Vec::new();
        let mut cards = std::iter::from_fn(|| Some(draws.card(DECKS, &mut shown)));
        let h = baccarat::deal(&mut cards).expect("a shoe of 416 deals a hand");
        outcome_of(&h)
    }

    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let h = hand_of(outcome)?;
        let s = sky(&h);
        bets.iter()
            .map(|b| {
                if let Some((n, d)) = sky_pays(b.kind) {
                    // The profit rounded down as Banker's is; on the 0.01 MINE quantum it is whole.
                    let profit = b.amount.checked_mul(n)? / d;
                    return Some(if sky_wins(b.kind, &s) {
                        b.amount.checked_add(profit)?
                    } else {
                        0
                    });
                }
                let t = target(b.kind)?;
                // The engine's arithmetic multiplies the stake by at most 95.
                b.amount.checked_mul(100)?;
                Some(baccarat::settlement(t, b.amount, &h))
            })
            .collect()
    }
}
