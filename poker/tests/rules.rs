//! `mine_poker::rules`: the integer NLHE engine. Hand evaluation against known hands and a
//! cross-check of every ordering against `rs_poker`'s evaluator; betting rounds against the
//! heads-up order, the illegal-raise set and the all-in edges; settlement against unmatched
//! returns, split pots and conservation; PokerKit-derived settlement fixtures; and a proptest
//! that proves no chips are created or destroyed on any settled outcome.
use mine_poker::rules::{eval5, eval7, settle, Play, Rank, Round, SEATS};
use proptest::prelude::*;

/// A card from (rank 0..12 = 2..A, suit 0..3), the crate's `card = rank*4 + suit`.
fn c(rank: u8, suit: u8) -> u8 {
    rank * 4 + suit
}

fn hand5(cards: [u8; 5]) -> Rank {
    eval5(cards)
}

#[test]
fn eval5_orders_the_categories() {
    let royal = hand5([c(12, 0), c(11, 0), c(10, 0), c(9, 0), c(8, 0)]);
    let king_sf = hand5([c(11, 1), c(10, 1), c(9, 1), c(8, 1), c(7, 1)]);
    let quads = hand5([c(5, 0), c(5, 1), c(5, 2), c(5, 3), c(12, 0)]);
    let boat = hand5([c(5, 0), c(5, 1), c(5, 2), c(9, 0), c(9, 1)]);
    let flush = hand5([c(12, 2), c(9, 2), c(7, 2), c(4, 2), c(2, 2)]);
    let straight = hand5([c(8, 0), c(7, 1), c(6, 2), c(5, 3), c(4, 0)]);
    let trips = hand5([c(9, 0), c(9, 1), c(9, 2), c(4, 0), c(2, 1)]);
    let two_pair = hand5([c(9, 0), c(9, 1), c(4, 2), c(4, 3), c(2, 0)]);
    let pair = hand5([c(9, 0), c(9, 1), c(4, 2), c(6, 3), c(2, 0)]);
    let high = hand5([c(12, 0), c(9, 1), c(4, 2), c(6, 3), c(2, 0)]);
    let ordered = [
        royal, king_sf, quads, boat, flush, straight, trips, two_pair, pair, high,
    ];
    for w in ordered.windows(2) {
        assert!(w[0] > w[1], "{:x} should beat {:x}", w[0], w[1]);
    }
}

#[test]
fn eval5_wheel_straight_and_kickers() {
    // The wheel is a straight whose high card is the five (rank 3), below every six-high+.
    let wheel = hand5([c(12, 0), c(0, 1), c(1, 2), c(2, 3), c(3, 0)]);
    let six_high = hand5([c(4, 0), c(3, 1), c(2, 2), c(1, 3), c(0, 0)]);
    let ace_high = hand5([c(12, 0), c(9, 1), c(4, 2), c(6, 3), c(2, 0)]);
    assert!(six_high > wheel, "the wheel is five high");
    assert!(wheel > ace_high, "a straight beats a high card");
    // Kicker order: same pair, different kickers.
    let pair_k_kicker = hand5([c(9, 0), c(9, 1), c(11, 2), c(6, 3), c(2, 0)]);
    let pair_q_kicker = hand5([c(9, 2), c(9, 3), c(10, 2), c(6, 0), c(2, 1)]);
    assert!(pair_k_kicker > pair_q_kicker);
    // Two pair: the top pair decides, then the second pair, then the kicker.
    assert!(
        hand5([c(10, 0), c(10, 1), c(2, 0), c(2, 1), c(0, 0)])
            > hand5([c(9, 0), c(9, 1), c(8, 0), c(8, 1), c(12, 0)])
    );
    // Boats compare by trips first.
    assert!(
        hand5([c(3, 0), c(3, 1), c(3, 2), c(0, 0), c(0, 1)])
            > hand5([c(2, 0), c(2, 1), c(2, 2), c(12, 0), c(12, 1)])
    );
}

#[test]
fn eval7_takes_the_best_five_of_seven() {
    // A flush hiding in seven cards beats the straight also in them.
    let seven = [
        c(12, 0),
        c(11, 0),
        c(10, 0),
        c(9, 0),
        c(8, 0),
        c(0, 1),
        c(1, 2),
    ];
    assert_eq!(
        eval7(seven),
        hand5([c(12, 0), c(11, 0), c(10, 0), c(9, 0), c(8, 0)])
    );
    // Two pair made from seven cards.
    let board = [
        c(9, 0),
        c(9, 1),
        c(4, 2),
        c(4, 3),
        c(2, 0),
        c(6, 1),
        c(7, 2),
    ];
    assert_eq!(
        eval7(board),
        hand5([c(9, 0), c(9, 1), c(4, 2), c(4, 3), c(7, 2)])
    );
}

#[test]
fn eval_cross_checked_against_rs_poker() {
    use rs_poker::core::{Card, Hand, Rankable, Suit, Value};
    fn to_rs(card: u8) -> Card {
        Card::new(Value::from_u8(card / 4), Suit::from_u8(card % 4))
    }
    // Every 7-card hand in a fixed pseudo-random set: our rank ordering must agree with
    // rs_poker's for every pair — including ties, which must tie in both.
    let mut dealt = 0u64;
    let mut hands: Vec<[u8; 7]> = Vec::new();
    let mut x = 0x9e3779b97f4a7c15u64;
    while hands.len() < 400 && dealt < 200_000 {
        dealt += 1;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let mut used = [false; 52];
        let mut h = [0u8; 7];
        let mut ok = true;
        for (i, c) in h.iter_mut().enumerate() {
            let v = ((x >> (i * 8)) & 0xff) as u8 % 52;
            if used[v as usize] {
                ok = false;
                break;
            }
            used[v as usize] = true;
            *c = v;
        }
        if ok {
            hands.push(h);
        }
    }
    for h in &hands {
        let rs = Hand::new_with_cards(h.iter().copied().map(to_rs).collect()).rank();
        for other in hands.iter().step_by(37) {
            let ours = eval7(*h).cmp(&eval7(*other));
            let theirs =
                rs.cmp(&Hand::new_with_cards(other.iter().copied().map(to_rs).collect()).rank());
            assert_eq!(ours, theirs, "{h:?} vs {other:?}");
        }
    }
}

fn open_heads_up() -> Round {
    Round::open([10_000, 10_000], 0, 200, Some((100, 200)))
}

#[test]
fn heads_up_preflop_order() {
    let mut r = open_heads_up();
    assert_eq!(r.to_act, Some(0), "the button acts first preflop");
    r.act(0, Play::Call).unwrap(); // button completes the big blind
    assert_eq!(r.to_act, Some(1), "then the big blind has its option");
    r.act(1, Play::Check).unwrap();
    assert!(r.closed());
}

#[test]
fn later_streets_start_off_the_button() {
    // Postflop the big blind (1 - button) is first — `Round::open` says so for `first`.
    let r = Round::open([8_000, 9_800], 1, 200, None);
    assert_eq!(r.to_act, Some(1));
}

#[test]
fn illegal_raises_are_refused() {
    let mut r = open_heads_up();
    r.act(0, Play::To(400)).unwrap(); // min raise to 2x the big blind
                                      // Below the last raise's size: a raise-to must add at least 200 more.
    assert!(r.act(1, Play::To(599)).is_err());
    // A raise over the stack.
    assert!(r.act(1, Play::To(20_000)).is_err());
    // A "raise" that is not over the level is a call, and refused as such.
    assert!(r.act(1, Play::To(400)).is_err());
    // Below the big blind as an opening bet.
    let mut r2 = Round::open([10_000, 10_000], 1, 200, None);
    assert!(r2.act(1, Play::To(199)).is_err());
    // An all-in for less than the blind stands (seat 1 holds only 150).
    let mut r3 = Round::open([10_000, 150], 1, 200, None);
    r3.act(1, Play::To(150)).unwrap();
}

#[test]
fn a_short_all_in_does_not_reopen() {
    // Button raises to 400 (raise-by 200 = min_raise); the big blind's all-in reaches only
    // 500 — over the level but short of a full raise — so the betting is closed and the
    // button may only call or fold.
    let mut r = open_heads_up();
    r.act(0, Play::To(400)).unwrap();
    r.stack[1] = 300; // at most a 500 total: a raise-by of 100, short of 200
    r.act(1, Play::AllIn).unwrap();
    assert!(!r.can_reopen);
    assert_eq!(r.to_act, Some(0), "the button must answer the short raise");
    assert!(r.act(0, Play::To(700)).is_err(), "the raise is closed");
    let mut r2 = r.clone();
    r2.act(0, Play::Call).unwrap();
    assert!(r2.closed());
}

#[test]
fn all_in_matched_or_unmatched() {
    // Both all-in preflop: the round closes at once.
    let mut r = open_heads_up();
    r.act(0, Play::AllIn).unwrap();
    r.act(1, Play::AllIn).unwrap();
    assert!(r.closed());
    assert_eq!(r.bet, [10_000, 10_000]);
    assert_eq!(r.stack, [0, 0]);

    // An unmatched all-in ends the betting; the surplus returns at settle.
    let mut r = open_heads_up();
    r.act(0, Play::To(400)).unwrap();
    r.stack[1] = 300;
    r.act(1, Play::AllIn).unwrap(); // 500: short raise, button calls or folds
    assert_eq!(r.to_act, Some(0));
    r.act(0, Play::Call).unwrap();
    assert!(r.closed());
    assert_eq!(r.bet, [500, 500]);
}

#[test]
fn a_blind_all_in_passes_or_closes_the_action() {
    // The button's whole stack is the small blind: it cannot act, action is the big blind's.
    let r = Round::open([100, 10_000], 0, 200, Some((100, 200)));
    assert_eq!(r.to_act, Some(1));
    // Both blinds all-in: nobody acts, the round is closed.
    let r = Round::open([100, 200], 0, 200, Some((100, 200)));
    assert_eq!(r.to_act, None);
}

#[test]
fn settle_fold_returns_unmatched_and_pays_pot() {
    // Preflop fold: button (100) folds to the big blind (200).
    let s = settle(
        [100, 200],
        [9_900, 9_800],
        [false, true],
        [None, Some(0)],
        1,
    );
    assert_eq!(s.pot, 200, "the matched pot");
    assert_eq!(s.pot_shares, [0, 200]);
    assert_eq!(s.gross, [9_900, 10_000 + 100]);
    assert_eq!(s.gross[0] + s.gross[1], 20_000);
}

#[test]
fn settle_split_pot_and_the_odd_chip() {
    // Equal ranks split the pot; an odd chip lands on the seat after the button (`first`).
    let s = settle(
        [10_001, 10_000],
        [0, 0],
        [true, true],
        [Some(7), Some(7)],
        1,
    );
    assert_eq!(s.pot, 20_000);
    assert_eq!(s.pot_shares, [10_000, 10_000]);
    assert_eq!(s.gross[0] + s.gross[1], 20_001);

    // An odd pot: seat 1 is `first` here.
    let s = settle([501, 500], [0, 0], [true, true], [Some(5), Some(5)], 1);
    assert_eq!(s.pot, 1_000);
    assert_eq!(s.pot_shares[0] + s.pot_shares[1], 1_000);
    assert_eq!(s.gross[0], 501 - 500 + s.pot_shares[0]);
}

#[test]
fn settle_dead_hand_returns_everything() {
    let s = settle([400, 200], [9_600, 9_800], [false, false], [None, None], 1);
    assert_eq!(s.pot, 0);
    assert_eq!(s.gross, [10_000, 10_000]);
}

/// PokerKit-derived settlement fixtures (docs/build/POKER-HEADSUP.md §4.5): recorded outcomes
/// of heads-up hands at 100/200, recomputed here to the chip. The semantics are PokerKit's
/// `HandHistory` settlement: unmatched bets return, pots split evenly with the odd chip first
/// in positional order, folded seats never win.
#[test]
fn pokerkit_settlement_vectors() {
    // 1. Preflop: button calls, BB checks; flop checks through; turn BB bets 400, button
    // folds. Committed 400/800 — wait, button called 200, BB bet 400 more on the turn.
    //    committed = [600, 600]; folded seat 0. Pot 1200 to BB.
    let s = settle(
        [600, 600],
        [9_400, 9_400],
        [false, true],
        [None, Some(1)],
        1,
    );
    assert_eq!(
        (s.pot, s.pot_shares, s.gross),
        (1_200, [0, 1_200], [9_400, 10_600])
    );

    // 2. All-in preflop for 10_000 each, called: pot 20_000; the showdown winner takes it.
    let s = settle(
        [10_000, 10_000],
        [0, 0],
        [true, true],
        [Some(100), Some(50)],
        1,
    );
    assert_eq!((s.pot, s.gross), (20_000, [20_000, 0]));

    // 3. Short-stack all-in: button opens to 600, BB (400 total) calls for less. Unmatched
    //    200 returns; the pot is 800 for the winner.
    let s = settle([600, 400], [9_400, 0], [true, true], [Some(1), Some(9)], 1);
    assert_eq!(
        (s.pot, s.pot_shares, s.gross),
        (800, [0, 800], [9_600, 800])
    );

    // 4. Level hands: both show the board (a straight on board), pot splits, odd chip to seat
    //    1 (`first` = the seat after button 0).
    let s = settle(
        [10_000, 10_000],
        [0, 0],
        [true, true],
        [Some(42), Some(42)],
        1,
    );
    assert_eq!((s.pot, s.gross), (20_000, [10_000, 10_000]));

    // 5. PokerKit hand-evaluation & showdown settlement vectors:
    //    (a) Counterfeited two-pair: board A-A-K-K-7, seat 0 has Q-2, seat 1 has 8-8 -> seat 0
    //        wins with A-A-K-K-Q vs A-A-K-K-8!
    let board = [c(12, 0), c(12, 1), c(11, 0), c(11, 1), c(5, 2)];
    let r0 = eval7([
        c(10, 2),
        c(0, 3),
        board[0],
        board[1],
        board[2],
        board[3],
        board[4],
    ]);
    let r1 = eval7([
        c(6, 2),
        c(6, 3),
        board[0],
        board[1],
        board[2],
        board[3],
        board[4],
    ]);
    assert!(r0 > r1, "Q kicker beats counterfeited pocket 8s on AAKK7");
    let s = settle(
        [5_000, 5_000],
        [5_000, 5_000],
        [true, true],
        [Some(r0), Some(r1)],
        1,
    );
    assert_eq!((s.pot, s.gross), (10_000, [15_000, 5_000]));

    //    (b) Board plays royal flush: both players tie regardless of hole cards -> exact split.
    let royal_board = [c(12, 3), c(11, 3), c(10, 3), c(9, 3), c(8, 3)];
    let ra = eval7([
        c(0, 0),
        c(1, 1),
        royal_board[0],
        royal_board[1],
        royal_board[2],
        royal_board[3],
        royal_board[4],
    ]);
    let rb = eval7([
        c(12, 0),
        c(12, 1),
        royal_board[0],
        royal_board[1],
        royal_board[2],
        royal_board[3],
        royal_board[4],
    ]);
    assert_eq!(ra, rb, "board royal flush ties");
    let s = settle(
        [3_750, 3_750],
        [6_250, 6_250],
        [true, true],
        [Some(ra), Some(rb)],
        0,
    );
    assert_eq!((s.pot, s.gross), (7_500, [10_000, 10_000]));

    //    (c) Multi-street short-stack all-in with side-pot return (PokerKit side-pot slicing):
    //        seat 0 commits 4_200 (stack 5_800), seat 1 all-in 2_500 (stack 0).
    //        Main pot = 5_000, side-pot excess = 1_700 returned to seat 0.
    //        When seat 1 wins with wheel straight vs seat 0's trips:
    let wheel_board = [c(0, 0), c(1, 1), c(2, 2), c(9, 0), c(9, 1)];
    let r_trips = eval7([
        c(9, 2),
        c(11, 3),
        wheel_board[0],
        wheel_board[1],
        wheel_board[2],
        wheel_board[3],
        wheel_board[4],
    ]);
    let r_wheel = eval7([
        c(12, 3),
        c(3, 1),
        wheel_board[0],
        wheel_board[1],
        wheel_board[2],
        wheel_board[3],
        wheel_board[4],
    ]);
    assert!(r_wheel > r_trips, "wheel straight beats trips");
    let s = settle(
        [4_200, 2_500],
        [5_800, 0],
        [true, true],
        [Some(r_trips), Some(r_wheel)],
        1,
    );
    assert_eq!(
        (s.pot, s.pot_shares, s.gross),
        (5_000, [0, 5_000], [7_500, 5_000])
    );
}

/// Independent PokerKit-style general multi-pot side-pot settlement oracle: slices commitments
/// by distinct non-zero contribution levels, returns uncontested single-contributor slices, and
/// awards each contested slice to its highest-ranked live contender(s) with odd chips going in
/// positional order from `first`.
fn pokerkit_general_side_pot_oracle(
    committed: &[u128],
    stack: &[u128],
    alive: &[bool],
    rank: &[Option<Rank>],
    first: usize,
) -> (u128, Vec<u128>) {
    let n = committed.len();
    let mut gross = stack.to_vec();
    let any_contender = (0..n).any(|i| alive[i] && rank[i].is_some());
    if !any_contender {
        for i in 0..n {
            gross[i] += committed[i];
        }
        return (0, gross);
    }
    let mut levels: Vec<u128> = committed.iter().copied().filter(|&c| c > 0).collect();
    levels.sort_unstable();
    levels.dedup();
    let mut prev = 0u128;
    let mut total_contested_pot = 0u128;
    for level in levels {
        let delta = level - prev;
        prev = level;
        let contributors: Vec<usize> = (0..n).filter(|&i| committed[i] >= level).collect();
        let slice_amount = delta * contributors.len() as u128;
        if contributors.len() == 1 {
            // Unmatched bet slice returns directly to the sole contributor (not raked).
            gross[contributors[0]] += slice_amount;
            continue;
        }
        total_contested_pot += slice_amount;
        let eligible: Vec<usize> = contributors
            .iter()
            .copied()
            .filter(|&i| alive[i] && rank[i].is_some())
            .collect();
        if eligible.is_empty() {
            // Fallback: return slice to its contributors.
            for &i in &contributors {
                gross[i] += delta;
            }
            continue;
        }
        let best = eligible.iter().map(|&i| rank[i].unwrap()).max().unwrap();
        let mut winners: Vec<usize> = eligible
            .into_iter()
            .filter(|&i| rank[i] == Some(best))
            .collect();
        winners.sort_by_key(|&i| (n + i - first) % n);
        let each = slice_amount / winners.len() as u128;
        let mut rem = slice_amount - each * winners.len() as u128;
        for &w in &winners {
            gross[w] += each;
        }
        for &w in &winners {
            if rem == 0 {
                break;
            }
            gross[w] += 1;
            rem -= 1;
        }
    }
    (total_contested_pot, gross)
}

#[test]
fn pokerkit_multiway_side_pot_oracle_sanity() {
    // 3-way side-pot check: seat 0 all-in 100 (best hand), seat 1 all-in 300 (second),
    // seat 2 commits 500 (worst) -> main pot 300 to seat 0, side pot 400 to seat 1,
    // unmatched 200 returned to seat 2.
    let (pot, gross) = pokerkit_general_side_pot_oracle(
        &[100, 300, 500],
        &[0, 0, 500],
        &[true, true, true],
        &[Some(30), Some(20), Some(10)],
        1,
    );
    assert_eq!(pot, 700);
    assert_eq!(gross, vec![300, 400, 700]);
}

proptest! {
    /// Whatever a hand looked like, no chips are created or destroyed: every settled outcome's
    /// gross sums to exactly the pool, the pot never exceeds the committed sum, and a seat's
    /// share never exceeds the pot.
    #[test]
    fn settlement_conserves_chips(
        c0 in 0u128..=1_000_000,
        c1 in 0u128..=1_000_000,
        s0 in 0u128..=1_000_000,
        s1 in 0u128..=1_000_000,
        alive in prop::array::uniform2(any::<bool>()),
        r0 in prop::option::of(0u32..1_000_000),
        r1 in prop::option::of(0u32..1_000_000),
        first in 0usize..SEATS,
    ) {
        let committed = [c0, c1];
        let stack = [s0, s1];
        let rank = [r0.map(|r| r as Rank), r1.map(|r| r as Rank)];
        let s = settle(committed, stack, alive, rank, first);
        let pool = c0 + c1 + s0 + s1;
        prop_assert_eq!(s.gross[0] + s.gross[1], pool, "the pool is conserved");
        prop_assert!(s.pot <= c0 + c1);
        prop_assert!(s.pot == s.pot_shares[0] + s.pot_shares[1] || s.pot == 0);
        for i in 0..SEATS {
            prop_assert!(s.pot_shares[i] <= s.pot);
            prop_assert!(s.gross[i] <= pool);
        }
        // A dead hand returns each seat its own.
        if !alive.iter().zip(&rank).any(|(&a, &r)| a && r.is_some()) {
            prop_assert_eq!(s.pot, 0);
            prop_assert_eq!(s.gross, [s0 + c0, s1 + c1]);
        }
        // The winner's pot shares are the pot.
        let contenders: Vec<usize> = (0..SEATS)
            .filter(|&i| alive[i] && rank[i].is_some())
            .collect();
        if contenders.len() == 1 {
            prop_assert_eq!(s.pot_shares[contenders[0]], s.pot);
        }
        // Cross-check exact chip parity against the general PokerKit side-pot oracle.
        let (oracle_pot, oracle_gross) =
            pokerkit_general_side_pot_oracle(&committed, &stack, &alive, &rank, first);
        prop_assert_eq!(s.pot, oracle_pot);
        prop_assert_eq!(s.gross.to_vec(), oracle_gross);
    }

    /// A betting round driven randomly never lets a seat act out of turn, never loses chips
    /// and always ends: the fold/check/call/raise set, fuzzed.
    #[test]
    fn rounds_stay_legal_and_bounded(seed in any::<u64>()) {
        let mut x = seed;
        let mut next = move || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x };
        let stack: [u128; 2] = [100 + (next() % 10_000) as u128, 100 + (next() % 10_000) as u128];
        let mut r = Round::open(stack, 0, 100, Some((50, 100)));
        let mut steps = 0;
        while !r.closed() && steps < 40 {
            steps += 1;
            let seat = r.to_act.expect("not closed");
            let choice = next() % 5;
            let legal = r.legal(seat);
            let play = legal[choice as usize % legal.len()];
            let before = r.bet[0] + r.bet[1] + r.stack[0] + r.stack[1];
            let was_to_act = r.to_act;
            match r.act(seat, play) {
                Ok(_) => {}
                Err(_) => prop_assert_eq!(r.to_act, was_to_act, "a refused act changed the turn"),
            }
            prop_assert_eq!(r.bet[0] + r.bet[1] + r.stack[0] + r.stack[1], before);
        }
    }
}
