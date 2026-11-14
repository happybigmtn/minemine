//! One house round, as pure functions of its bets, its choices and its seeds: what the chain runs
//! (`state.rs`) and what the app's twins are held to by recorded rounds
//! (`docs/build/HOUSE-API.md`, "Fixtures").
//!
//! A round moves in steps. Each step waits for one seed: the chain's seed of the view after the
//! block that asked for the step (the bet, a choice, or the block a choice timed out in).
//!
//! - **Roulette, Dragon Tiger, Craps, The Well, Hold the Line**: one step. The seed draws the
//!   outcome (`games::draw`) and the round settles.
//! - **Sprint**: step 0 draws the floor, 5 to 11, and the player plays a card; step 1 draws the
//!   slip, 0 to 4, and the round settles.
//! - **Blackjack**: step 0 deals the player two cards and the dealer's up card; each hit's step
//!   draws one card; the stand's step plays the dealer out and settles.

use crate::blackjack::{self, Hand};
use crate::draw::int;
use crate::frac::{pay, Ratio};
use crate::games::{self, Bet, Decided, BLACKJACK, SPRINT};
use mine_core::Hash;
use mine_kernel::num::{div_rem_wide, mul_wide};
use mine_kernel::GameId;

/// What a step resolves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    /// The round's first step: the bet itself.
    Open,
    /// Blackjack: a card, the stake grown by 13 / c if it survives.
    Hit,
    /// Blackjack: stand; the dealer plays out.
    Stand,
    /// Sprint: this card, 1 to 8.
    Card(u8),
}

/// A choice's byte in `HouseAct` (`docs/build/HOUSE-API.md`): Blackjack's 0 stand and 1 hit;
/// Sprint's card, 1 to 8.
pub fn move_of(game: GameId, action: u8) -> Option<Move> {
    match (game, action) {
        (BLACKJACK, 0) => Some(Move::Stand),
        (BLACKJACK, 1) => Some(Move::Hit),
        (SPRINT, 1..=8) => Some(Move::Card(action)),
        _ => None,
    }
}

/// Where a round's play stands between steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Play {
    /// Nothing drawn yet.
    Fresh,
    /// Sprint: the floor is shown.
    Floor(u8),
    /// Blackjack: the hand.
    Hand(Hand),
}

/// What a step did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stepped {
    /// The player is to choose.
    Choose(Play),
    /// The round goes on to another step by itself, with this move: a natural or a hand that may
    /// not hit stands.
    Then(Play, Move),
    /// The round is decided.
    Done(Settled),
}

/// A decided round: what it drew, and what each bet returns before the fee.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settled {
    /// What was drawn, as bytes (`docs/build/HOUSE-API.md`, "Outcomes").
    pub outcome: Vec<u8>,
    /// What each bet returns, in units, before the fee.
    pub returns: Vec<u128>,
    /// The round's reference cost: what a conventional casino's same bets would have cost,
    /// hedges netted, rounded down. Saved is this less the fee.
    pub reference: u128,
}

impl Settled {
    /// What the round returns in all.
    pub fn returned(&self) -> u128 {
        self.returns.iter().sum()
    }
}

/// The reference cost of bets (`HOUSE-MODE.md`, section 5): `floor(sum of stake x edge x (S - G)
/// / S)`, with `S` the round's stake and `G` the least it could return. The sum is exact; `G` is
/// the least in units, each win rounded down.
pub fn reference(game: GameId, bets: &[Bet], least: u128) -> u128 {
    let stake: u128 = bets.iter().map(|b| b.amount).sum();
    if stake == 0 || least >= stake {
        return 0;
    }
    // A common denominator of the edges' (each divides 9,900, or is 37, 830 or 200).
    let edges: Vec<Ratio> = bets.iter().map(|b| games::edge(game, b.kind)).collect();
    let mut den: u128 = 1;
    for e in &edges {
        den = den / crate::frac::gcd(den, e.den) * e.den;
    }
    let mut num: u128 = 0;
    for (bet, e) in bets.iter().zip(&edges) {
        num += bet.amount * e.num * (den / e.den);
    }
    let (hi, lo) = mul_wide(num, stake - least);
    div_rem_wide(hi, lo, den * stake).map_or(0, |(q, _)| q)
}

fn returns_of(
    game: GameId,
    bets: &[Bet],
    drawn: &games::Drawn,
    seed: &Hash,
    round: u64,
) -> Vec<u128> {
    bets.iter()
        .enumerate()
        .map(|(i, bet)| match games::decided(game, bet.kind, drawn) {
            Decided::Pays(p) => pay(bet.amount, p, seed, round, i as u32),
            Decided::Push => bet.amount,
            Decided::Lose => 0,
        })
        .collect()
}

/// One step of a round on its seed.
pub fn step(
    game: GameId,
    round: u64,
    bets: &[Bet],
    play: &Play,
    next: Move,
    seed: &Hash,
) -> Option<Stepped> {
    let stake: u128 = bets.iter().map(|b| b.amount).sum();
    let card = |i: u32| blackjack::value(int(seed, round, i, 13) as u8);
    Some(match (game, play, next) {
        (SPRINT, Play::Fresh, Move::Open) => {
            Stepped::Choose(Play::Floor(5 + int(seed, round, 0, 7) as u8))
        }
        (SPRINT, Play::Floor(floor), Move::Card(c)) => {
            if !games::sprint_playable(*floor, c) {
                return None;
            }
            let slip = int(seed, round, 0, 5) as u8;
            let k = games::sprint_stays(*floor, c);
            let returned = if c + slip <= *floor {
                pay(stake, Ratio::new(5, k), seed, round, 0)
            } else {
                0
            };
            Stepped::Done(Settled {
                outcome: vec![*floor, c, slip],
                returns: vec![returned],
                reference: reference(game, bets, 0),
            })
        }
        (BLACKJACK, Play::Fresh, Move::Open) => {
            let hand = Hand {
                cards: vec![card(0), card(1)],
                up: card(2),
                ride: Ratio::ONE,
            };
            after_card(hand)
        }
        (BLACKJACK, Play::Hand(hand), Move::Hit) => {
            if !hand.may_hit() {
                return None;
            }
            let mut hand = hand.clone();
            hand.ride = hand.ride.mul(hand.hit_price());
            hand.cards.push(card(0));
            if hand.bust() {
                return Some(Stepped::Done(Settled {
                    outcome: bj_outcome(&hand, &[]),
                    returns: vec![0],
                    reference: reference(game, bets, 0),
                }));
            }
            after_card(hand)
        }
        (BLACKJACK, Play::Hand(hand), Move::Stand) => {
            let dealer = blackjack::dealer_play(hand.up, |i| int(seed, round, i, 13) as u8);
            let ratio = blackjack::stand_settles(hand, &dealer);
            Stepped::Done(Settled {
                outcome: bj_outcome(hand, &dealer),
                returns: vec![pay(stake, ratio, seed, round, 0)],
                reference: reference(game, bets, 0),
            })
        }
        (_, Play::Fresh, Move::Open) => {
            let drawn = games::draw(game, seed, round, bets)?;
            let (_, least) = games::extremes(game, bets);
            Stepped::Done(Settled {
                outcome: outcome_bytes(&drawn),
                returns: returns_of(game, bets, &drawn, seed, round),
                reference: reference(game, bets, least),
            })
        }
        _ => return None,
    })
}

/// After a Blackjack card: a hand that may still hit chooses; one that may not stands by itself.
fn after_card(hand: Hand) -> Stepped {
    if hand.may_hit() {
        Stepped::Choose(Play::Hand(hand))
    } else {
        Stepped::Then(Play::Hand(hand), Move::Stand)
    }
}

/// Blackjack's outcome bytes: the player's cards, 0, the dealer's cards (none if the player bust).
fn bj_outcome(hand: &Hand, dealer: &[u8]) -> Vec<u8> {
    let mut out = hand.cards.clone();
    out.push(0);
    if dealer.is_empty() {
        out.push(hand.up);
    } else {
        out.extend_from_slice(dealer);
    }
    out
}

/// A one-seed table's outcome as bytes.
pub fn outcome_bytes(drawn: &games::Drawn) -> Vec<u8> {
    match drawn {
        games::Drawn::Pocket(p) => vec![*p],
        games::Drawn::Cards { dragon, tiger } => vec![dragon.rank, dragon.suit, tiger.rank, tiger.suit],
        games::Drawn::Rolls(r) => r.iter().flat_map(|(a, b)| [*a, *b]).collect(),
        games::Drawn::Baccarat(c) => c.player.iter().chain(&c.banker).flat_map(|x| [x.rank, x.suit]).collect(),
        games::Drawn::Water(w) => vec![*w],
        games::Drawn::Out(l) => vec![*l],
    }
}

/// Checks a bet and works out its cover: the most it can return, less its stake. `None` with the
/// reason if the bet is not one.
pub fn cover(game: GameId, bets: &[Bet]) -> Result<(u128, u128), &'static str> {
    if !games::GAMES.contains(&game) {
        return Err("house/no-such-game");
    }
    let single = matches!(game, BLACKJACK | SPRINT);
    if bets.is_empty() || bets.len() > games::MOST_BETS || (single && bets.len() != 1) {
        return Err("house/bad-bets");
    }
    let mut stake: u128 = 0;
    for bet in bets {
        if bet.amount == 0 || !games::valid_kind(game, bet.kind) {
            return Err("house/bad-bets");
        }
        stake = stake.checked_add(bet.amount).ok_or("house/bad-bets")?;
    }
    // Every product below stays under 2^128 for any stake of MINE that can exist (10^27 units).
    if stake > 10u128.pow(27) {
        return Err("house/bad-bets");
    }
    let most = match game {
        BLACKJACK => stake * blackjack::COVER_TIMES,
        SPRINT => stake * 5,
        _ => games::extremes(game, bets).0,
    };
    Ok((stake, most.saturating_sub(stake)))
}
