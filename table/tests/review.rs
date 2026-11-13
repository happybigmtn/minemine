//! An adversarial review of the skill tables' money path (`docs/build/CHAIN-TABLES.md`): each
//! test here is an attack that worked on `lane/chain-tables` before its fix.
use mine_core::payouts;
use mine_table::settle_places;

/// The tie round is played on the game's own scores (`kit::tied_for_paid`), but the pool is
/// divided by those scores less what missed openings took. A seat a penalty brings level with
/// another must not be ordered above it by a tie round the other never played.
#[test]
fn a_tie_round_orders_only_the_seats_it_was_played_for() {
    // Four seats, two paid places (65 and 35). Seats 0 and 1 end level on 500 for the first two
    // places, so they play the tie round, and seat 0 wins it. Seat 0 had missed an opening in a
    // round it gained 100 in, so it is paid on 400: level with seat 2, who never played a tie.
    let scores = [500, 500, 400, 0];
    let penalties = [100, 0, 0, 0];
    let keys = [3_000_000, 0, 0, 0];
    let adjusted: Vec<i64> = scores.iter().zip(&penalties).map(|(s, p)| s - p).collect();
    let places = settle_places(&adjusted, &scores, Some(&keys));
    assert_eq!(
        places,
        vec![vec![1], vec![0, 2], vec![3]],
        "seats 0 and 2 are level and neither played the other off: they share second"
    );
    let split = payouts(&places, &[6_500, 3_500], 1_000_000);
    assert_eq!(split, [175_000, 650_000, 175_000, 0]);
    // Seats the tie round was played for, level on the paid score too, are still ordered by it.
    let places = settle_places(&scores, &scores, Some(&keys));
    assert_eq!(places, vec![vec![0], vec![1], vec![2], vec![3]]);
}
