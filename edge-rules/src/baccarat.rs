//! Baccarat: Player and Banker, the third-card rule, the commission shoe (the engine's
//! `src/baccarat/rules.rs`).
//!
//! Copied without the engine's `Table` (its book, undo, rebet, betting policy and the `StdRng`
//! shoe), its continuation and `serde` (`VENDOR.md`): the chain deals each round from a fresh
//! 8-deck shoe shuffled by its seed. Only the commission shoe's five targets the chain offers are
//! here (Player, Banker at 19 to 20, Tie, and the two pairs); the engine's no-commission mode,
//! Super Six, the bonuses, Either Pair and Perfect Pair are left in the engine. `deal`,
//! `banker_draw`, `score` and `payout` are the engine's own, unchanged; `settlement` settles a
//! `u128` stake by the engine's arithmetic, a profit `⌊stake × n / d⌋`.

pub use crate::card::Card;
use crate::law::{Frac, Law, Net};

/// Decks in a fresh shoe.
pub const DECKS: u16 = 8;

/// A target, by the engine's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bet {
    /// Player nearer nine, 1:1; a tie pushes.
    Player,
    /// Banker nearer nine, 19:20 (the commission shoe); a tie pushes.
    Banker,
    /// Equal totals, 8:1.
    Tie,
    /// Player's first two cards of one rank, 11:1.
    PlayerPair,
    /// Banker's first two cards of one rank, 11:1.
    BankerPair,
}

impl Bet {
    /// Every target here.
    pub const ALL: [Self; 5] = [
        Self::Player,
        Self::Banker,
        Self::Tie,
        Self::PlayerPair,
        Self::BankerPair,
    ];

    /// Its name, as the engine names it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Player => "Player",
            Self::Banker => "Banker",
            Self::Tie => "Tie",
            Self::PlayerPair => "Player Pair",
            Self::BankerPair => "Banker Pair",
        }
    }

    /// Its short name, as the engine has it.
    #[must_use]
    pub fn mnemonic(self) -> &'static str {
        match self {
            Self::Player => "p",
            Self::Banker => "b",
            Self::Tie => "t",
            Self::PlayerPair => "pp",
            Self::BankerPair => "bp",
        }
    }

    /// Its profit on a win, `(n, d)` for `n:d` (the commission shoe's Banker is 95:100).
    #[must_use]
    pub fn ratio(self) -> (u128, u128) {
        match self {
            Self::Player => (1, 1),
            Self::Banker => (95, 100),
            Self::Tie => (8, 1),
            Self::PlayerPair | Self::BankerPair => (11, 1),
        }
    }

    /// The engine's wager id of its par-sheet row.
    #[must_use]
    pub fn wager(self) -> &'static str {
        match self {
            Self::Player => "baccarat.player",
            Self::Banker => "baccarat.banker_commission",
            Self::Tie => "baccarat.tie",
            Self::PlayerPair | Self::BankerPair => "baccarat.pair",
        }
    }
}

/// Who won a hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Winner {
    /// Player's total is nearer nine.
    Player,
    /// Banker's total is nearer nine.
    Banker,
    /// Equal totals.
    Tie,
}

/// A dealt hand: two or three cards each, in the order dealt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hand {
    /// Player's cards.
    pub player: Vec<Card>,
    /// Banker's cards.
    pub banker: Vec<Card>,
    /// Who won.
    pub winner: Winner,
    /// Either side made 8 or 9 on its first two cards, so neither drew.
    pub natural: bool,
}

/// A hand's total: the sum of its values, tens and faces 0, modulo ten.
#[must_use]
pub fn score(cards: &[Card]) -> u8 {
    cards.iter().map(|c| c.value()).sum::<u8>() % 10
}

/// Whether Banker draws a third card at `total`, given Player's third card's value, if Player drew.
#[must_use]
pub fn banker_draw(total: u8, player_third: Option<u8>) -> bool {
    match player_third {
        None => total <= 5,
        Some(v) => match total {
            0..=2 => true,
            3 => v != 8,
            4 => matches!(v, 2..=7),
            5 => matches!(v, 4..=7),
            6 => matches!(v, 6..=7),
            _ => false,
        },
    }
}

fn hand(player: Vec<Card>, banker: Vec<Card>, natural: bool) -> Hand {
    let winner = match score(&player).cmp(&score(&banker)) {
        std::cmp::Ordering::Greater => Winner::Player,
        std::cmp::Ordering::Less => Winner::Banker,
        std::cmp::Ordering::Equal => Winner::Tie,
    };
    Hand {
        player,
        banker,
        winner,
        natural,
    }
}

/// Deals a hand from `cards` in order: Player, Banker, Player, Banker, then Player's third card
/// if the rule calls it, then Banker's. The engine's `deal`.
///
/// # Errors
/// When `cards` runs out.
pub fn deal(cards: &mut impl Iterator<Item = Card>) -> Result<Hand, String> {
    let mut take = || cards.next().ok_or_else(|| String::from("Shoe is empty"));
    let p1 = take()?;
    let b1 = take()?;
    let p2 = take()?;
    let b2 = take()?;
    let mut player = vec![p1, p2];
    let mut banker = vec![b1, b2];
    let natural = score(&player) >= 8 || score(&banker) >= 8;
    if !natural {
        let third = if score(&player) <= 5 {
            let c = take()?;
            player.push(c);
            Some(c.value())
        } else {
            None
        };
        if banker_draw(score(&banker), third) {
            banker.push(take()?);
        }
    }
    Ok(hand(player, banker, natural))
}

/// A target's profit ratio on a hand and whether it pushes: the engine's `payout` on the
/// commission shoe, for the targets here.
#[must_use]
pub fn payout(bet: Bet, h: &Hand) -> ((u128, u128), bool) {
    let player_pair = h.player[0].rank == h.player[1].rank;
    let banker_pair = h.banker[0].rank == h.banker[1].rank;
    let tie = h.winner == Winner::Tie;
    let ratio = match bet {
        Bet::Player if h.winner == Winner::Player => (1, 1),
        Bet::Banker if h.winner == Winner::Banker => (95, 100),
        Bet::Tie if tie => (8, 1),
        Bet::PlayerPair if player_pair => (11, 1),
        Bet::BankerPair if banker_pair => (11, 1),
        _ => (0, 1),
    };
    let push = tie && matches!(bet, Bet::Player | Bet::Banker);
    (ratio, push)
}

/// One target's settlement: what it returns, the stake included. The profit is rounded down,
/// `⌊stake × n / d⌋`, as the engine rounds its cents.
#[must_use]
pub fn settlement(bet: Bet, stake: u128, h: &Hand) -> u128 {
    let ((n, d), push) = payout(bet, h);
    if n > 0 {
        stake + stake * n / d
    } else if push {
        stake
    } else {
        0
    }
}

const fn f(num: u128, den: u128) -> Frac {
    Frac { num, den }
}

const fn n(num: i128, den: u128) -> Net {
    Net { num, den }
}

/// The four par-sheet rows of the targets here, copied from the engine's
/// `wager-params-v2.json` (`vendor/wager-params-v2.baccarat.json`); `tests/baccarat.rs` holds
/// each to that file and to an exact enumeration of the deal from a fresh 8-deck shoe.
pub const LAWS: &[Law] = &[
    Law {
        wager: "baccarat.player",
        edge: f(241_149_546_272, 19_524_993_263_685),
        max_profit: 1,
        outcomes: &[
            (f(8_954_111_587_648, 19_524_993_263_685), n(-1, 1)),
            (f(619_306_544_887, 6_508_331_087_895), n(0, 1)),
            (f(8_712_962_041_376, 19_524_993_263_685), n(1, 1)),
        ],
    },
    Law {
        wager: "baccarat.banker_commission",
        edge: f(114_753_351_728, 10_847_218_479_825),
        max_profit: 1,
        outcomes: &[
            (f(8_712_962_041_376, 19_524_993_263_685), n(-1, 1)),
            (f(619_306_544_887, 6_508_331_087_895), n(0, 1)),
            (f(8_954_111_587_648, 19_524_993_263_685), n(19, 20)),
        ],
    },
    Law {
        wager: "baccarat.tie",
        edge: f(103_841_353_768, 723_147_898_655),
        max_profit: 8,
        outcomes: &[
            (f(5_889_024_543_008, 6_508_331_087_895), n(-1, 1)),
            (f(619_306_544_887, 6_508_331_087_895), n(8, 1)),
        ],
    },
    Law {
        wager: "baccarat.pair",
        edge: f(43, 415),
        max_profit: 11,
        outcomes: &[(f(384, 415), n(-1, 1)), (f(31, 415), n(11, 1))],
    },
];

/// The law of a baccarat wager id.
#[must_use]
pub fn law(wager: &str) -> Option<&'static Law> {
    LAWS.iter().find(|l| l.wager == wager)
}
