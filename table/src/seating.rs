//! Batched seating: how the entrants of one tick become tables (GDD section 11, "How a seat is
//! assigned" and "Two bands by rating"). Pure functions of the entrants, their ratings and the
//! chain's seed, so anyone can recompute who sat where.
use mine_core::{keccak256, shuffle, Hash, Rng};
use mine_kernel::AccountId;

/// The numbers a tick seats by. All are hypotheses in the design ([H]) and changeable on notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeatingRules {
    /// The fewest seats at a batched table: six.
    pub min_seats: usize,
    /// The most: eight.
    pub max_seats: usize,
    /// From this many entrants a tick is split at the median rating into two bands: twelve.
    pub band_from: usize,
}

/// One entrant of a tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entrant {
    /// Its key.
    pub key: AccountId,
    /// Its rating: what it has won less what it has bought in for at batched tiers, in lowest
    /// buy-ins. Losing on purpose lowers it only by the buy-ins lost.
    pub rating: i64,
    /// Ticks it has already waited through without a seat.
    pub waited: u32,
}

/// What a tick decided.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Seating {
    /// The tables, each a list of keys in seat order.
    pub tables: Vec<Vec<AccountId>>,
    /// The entrants no table had room for. They roll into the next tick.
    pub rolled: Vec<AccountId>,
    /// How many bands the tick was split into: one or two.
    pub bands: u8,
}

/// How many tables a band of `n` makes and how many of its entrants sit. Every table has between
/// the fewest and the most seats; as many entrants sit as that allows.
pub fn table_sizes(n: usize, rules: &SeatingRules) -> Vec<usize> {
    let (lo, hi) = (rules.min_seats, rules.max_seats);
    if lo == 0 || hi < lo || n < lo {
        return Vec::new();
    }
    let most_tables = n / lo;
    let fewest_tables = n.div_ceil(hi);
    if fewest_tables <= most_tables {
        // Everyone sits, as evenly as the count allows.
        let base = n / fewest_tables;
        let extra = n % fewest_tables;
        return (0..fewest_tables)
            .map(|i| base + usize::from(i < extra))
            .collect();
    }
    // Too many for full tables and too few for one more: full tables, and the rest roll.
    vec![hi; most_tables]
}

fn seat_band(
    band: &mut [Entrant],
    seed: &Hash,
    label: u8,
    rules: &SeatingRules,
    out: &mut Seating,
) {
    let mut tagged = Vec::with_capacity(33);
    tagged.extend_from_slice(seed);
    tagged.push(label);
    let mut rng = Rng::from_seed(&keccak256(&tagged));
    shuffle(band, &mut rng);
    let sizes = table_sizes(band.len(), rules);
    let seated: usize = sizes.iter().sum();
    // Whoever has waited longest sits first; the shuffle decides among equals.
    let mut order: Vec<usize> = (0..band.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(band[i].waited), i));
    let mut sitting: Vec<usize> = order[..seated].to_vec();
    sitting.sort_unstable();
    let mut at = 0;
    for size in sizes {
        out.tables.push(
            sitting[at..at + size]
                .iter()
                .map(|&i| band[i].key)
                .collect(),
        );
        at += size;
    }
    out.rolled
        .extend(order[seated..].iter().map(|&i| band[i].key));
}

/// Seat one tick's entrants. With `band_from` entrants or more they are split at the median
/// rating into two bands and each band is shuffled across its tables; with fewer the tick seats
/// one band. `seed` is the chain's seed for the tick, fixed after the entrants were.
pub fn seat(entrants: &[Entrant], seed: &Hash, rules: &SeatingRules) -> Seating {
    let mut all = entrants.to_vec();
    all.sort_by_key(|a| (a.rating, a.key));
    let mut out = Seating::default();
    if all.len() >= rules.band_from && all.len() / 2 >= rules.min_seats {
        let (low, high) = all.split_at_mut(entrants.len() / 2);
        out.bands = 2;
        seat_band(low, seed, 0, rules, &mut out);
        seat_band(high, seed, 1, rules, &mut out);
    } else {
        out.bands = 1;
        seat_band(&mut all, seed, 0, rules, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const RULES: SeatingRules = SeatingRules {
        min_seats: 6,
        max_seats: 8,
        band_from: 12,
    };

    fn key(n: u32) -> AccountId {
        let mut k = [0u8; 32];
        k[..4].copy_from_slice(&n.to_be_bytes());
        AccountId(k)
    }

    fn entrants(n: u32) -> Vec<Entrant> {
        (0..n)
            .map(|i| Entrant {
                key: key(i),
                rating: i as i64,
                waited: 0,
            })
            .collect()
    }

    #[test]
    fn fewer_than_six_roll_into_the_next_tick() {
        for n in 0..6 {
            let s = seat(&entrants(n), &[1; 32], &RULES);
            assert!(s.tables.is_empty());
            assert_eq!(s.rolled.len(), n as usize);
        }
    }

    #[test]
    fn six_to_eight_make_one_table_and_nine_to_eleven_leave_the_rest_waiting() {
        for n in 6..=8 {
            let s = seat(&entrants(n), &[2; 32], &RULES);
            assert_eq!(s.tables.len(), 1);
            assert_eq!(s.tables[0].len(), n as usize);
            assert!(s.rolled.is_empty());
        }
        for n in 9..=11 {
            let s = seat(&entrants(n), &[2; 32], &RULES);
            assert_eq!(s.tables.len(), 1);
            assert_eq!(s.tables[0].len(), 8);
            assert_eq!(s.rolled.len(), n as usize - 8);
        }
    }

    #[test]
    fn twelve_or_more_are_split_at_the_median_rating() {
        let s = seat(&entrants(16), &[3; 32], &RULES);
        assert_eq!(s.bands, 2);
        assert_eq!(s.tables.len(), 2);
        let low: Vec<AccountId> = (0..8).map(key).collect();
        for table in &s.tables {
            let in_low = table.iter().filter(|k| low.contains(k)).count();
            assert!(
                in_low == 0 || in_low == table.len(),
                "a table mixes the two bands"
            );
        }
    }

    #[test]
    fn the_longest_wait_sits_first() {
        let mut list = entrants(10);
        list[9].waited = 2;
        list[4].waited = 1;
        for seed in 0..50u8 {
            let s = seat(&list, &[seed; 32], &RULES);
            assert!(s.tables[0].contains(&key(9)) && s.tables[0].contains(&key(4)));
        }
    }

    #[test]
    fn the_seed_decides_the_tables() {
        let list = entrants(32);
        let a = seat(&list, &[4; 32], &RULES);
        let b = seat(&list, &[5; 32], &RULES);
        assert_eq!(a, seat(&list, &[4; 32], &RULES));
        assert_ne!(a.tables, b.tables);
    }

    proptest! {
        #[test]
        fn every_entrant_sits_once_or_rolls_and_every_table_has_six_to_eight(
            n in 0u32..200, seed in any::<[u8; 32]>(), ratings in proptest::collection::vec(-50i64..50, 200),
            waits in proptest::collection::vec(0u32..3, 200),
        ) {
            let list: Vec<Entrant> = (0..n).map(|i| Entrant { key: key(i), rating: ratings[i as usize], waited: waits[i as usize] }).collect();
            let s = seat(&list, &seed, &RULES);
            let mut seen: Vec<AccountId> = s.tables.iter().flatten().copied().chain(s.rolled.iter().copied()).collect();
            seen.sort();
            let mut all: Vec<AccountId> = list.iter().map(|e| e.key).collect();
            all.sort();
            prop_assert_eq!(seen, all);
            for table in &s.tables {
                prop_assert!((6..=8).contains(&table.len()));
            }
            // Nobody rolls while a table could still have been made for them.
            prop_assert!(s.rolled.len() < 6 * s.bands as usize + 6);
            if n >= 12 {
                prop_assert_eq!(s.bands, 2);
                // No seat of the upper band is rated below a seat of the lower band.
                let mut sorted = list.clone();
                sorted.sort_by_key(|a| (a.rating, a.key));
                let cut = sorted[(n / 2) as usize].rating;
                let low: Vec<AccountId> = sorted[..(n / 2) as usize].iter().map(|e| e.key).collect();
                for table in &s.tables {
                    let in_low = table.iter().filter(|k| low.contains(k)).count();
                    prop_assert!(in_low == 0 || in_low == table.len());
                    if in_low == 0 {
                        for k in table {
                            prop_assert!(list.iter().find(|e| e.key == *k).unwrap().rating >= cut);
                        }
                    }
                }
            }
        }

        #[test]
        fn table_sizes_seat_as_many_as_six_to_eight_allows(n in 0usize..500) {
            let sizes = table_sizes(n, &RULES);
            let seated: usize = sizes.iter().sum();
            prop_assert!(sizes.iter().all(|s| (6..=8).contains(s)));
            prop_assert!(seated <= n);
            // Whoever is left over could not have made a table, and no full table had room.
            prop_assert!(n - seated < 6);
            if seated < n {
                prop_assert!(sizes.iter().all(|s| *s == 8));
            }
        }
    }
}
