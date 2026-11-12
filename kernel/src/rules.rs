//! The arithmetic of the rules, as pure functions over numbers: no state, no maps. `apply` calls
//! these and does nothing with money that they did not compute. They are public so that each can
//! be proven for every input on its own (`chain/proofs`), which is where bounded model checking
//! is complete: the only bound is the number of seats at a table, and the design sets that at eight.

use crate::effect::Refusal;
use crate::num::{part, Amount};
use crate::types::Asset;

/// How a table's pool is divided when its heat pays (GDD 9.3, invariant 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Division {
    /// What the seats are paid in all.
    pub paid: Amount,
    /// 1% of the pool, burned.
    pub burned: Amount,
    /// What division left unpaid, burned with it.
    pub dust: Amount,
    /// 0.5% of the pool, to validators' places.
    pub places: Amount,
    /// 0.5% of the pool, to stakers.
    pub stakers: Amount,
}

/// The rake on a table's pool: the three parts taken before the seats are paid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rake {
    /// To be burned: 1% of the pool.
    pub burned: Amount,
    /// To validators' places: 0.5%.
    pub places: Amount,
    /// To stakers: 0.5%.
    pub stakers: Amount,
}

/// The rake on a pool, each part rounded down.
pub fn rake_of(pool: Amount, burn_bps: u32, places_bps: u32, stakers_bps: u32) -> Rake {
    Rake {
        burned: part(pool, burn_bps),
        places: part(pool, places_bps),
        stakers: part(pool, stakers_bps),
    }
}

/// Checks a division of a table's pool against the pool and its rake, and names where every unit
/// of the pool goes.
///
/// `split` is what the table layer wants each seat paid. It is accepted only if it adds up to the
/// pool less the rake, less at most `dust_per_seat` units a seat. For every accepted division
/// `paid + burned + dust + places + stakers == pool`: a table pays exactly what it held. There is
/// no division in this function, so it is proven for every input (`chain/proofs/src/table.rs`).
pub fn divide(
    pool: Amount,
    rake: Rake,
    split: &[Amount],
    dust_per_seat: Amount,
) -> Result<Division, Refusal> {
    let Rake {
        burned,
        places,
        stakers,
    } = rake;
    let taken = match burned
        .checked_add(places)
        .and_then(|sum| sum.checked_add(stakers))
    {
        Some(taken) if taken <= pool => taken,
        _ => return Err(Refusal::SplitDoesNotAddUp),
    };
    let payable = pool - taken;
    let mut paid: Amount = 0;
    for amount in split {
        paid = match paid.checked_add(*amount) {
            Some(sum) => sum,
            None => return Err(Refusal::SplitDoesNotAddUp),
        };
    }
    if paid > payable {
        return Err(Refusal::SplitDoesNotAddUp);
    }
    // Dust left by division is burned, and is never more than rounding can leave (GDD 9.3).
    let dust = payable - paid;
    if dust > dust_per_seat.saturating_mul(split.len() as Amount) {
        return Err(Refusal::SplitDoesNotAddUp);
    }
    Ok(Division {
        paid,
        burned,
        dust,
        places,
        stakers,
    })
}

/// `divide` on the rake the parameters give: what `apply` calls when a heat pays.
pub fn divide_pool(
    pool: Amount,
    split: &[Amount],
    burn_bps: u32,
    places_bps: u32,
    stakers_bps: u32,
    dust_per_seat: Amount,
) -> Result<Division, Refusal> {
    divide(
        pool,
        rake_of(pool, burn_bps, places_bps, stakers_bps),
        split,
        dust_per_seat,
    )
}

/// The weeks in which an account paid rake at a batched tier, as bits, seen from `week`: bit 0 is
/// `week` itself and bit 3 three weeks before. `weeks` was last written in `last` (GDD 9.5, "A
/// kept newcomer": three of the last four weeks).
pub fn weeks_played(weeks: u8, last: u64, week: u64) -> u8 {
    let gone = week.saturating_sub(last);
    if gone >= 4 {
        0
    } else {
        (weeks << gone) & 0b1111
    }
}

/// `whole * part / of`, rounded down, and nothing where there is nothing to share.
pub fn share_of(whole: Amount, part: Amount, of: Amount) -> Amount {
    if whole == 0 || part == 0 || of == 0 {
        0
    } else {
        crate::num::mul_div(whole, part.min(of), of)
    }
}

/// The size of the bank's trade, in Embers (GDD 9.5, the bank's lines 4 and 5): a share of the
/// pool's Embers, and never more than a share of what the bank itself holds, counted in Embers at
/// the pool's price. `own_worth` is that count.
pub fn bank_size(pool_embers: Amount, own_worth: Amount, pool_bps: u32, own_bps: u32) -> Amount {
    part(pool_embers, pool_bps).min(part(own_worth, own_bps))
}

/// What a sale of `net` receives in a batch that leaves `x1` Embers and `y1` MINE to divide
/// (GDD 9.8): a rounded-down share at the batch's one price, `(y1 / x1)` MINE for an Ember.
pub fn quote(sell: Asset, net: Amount, x1: Amount, y1: Amount) -> Amount {
    if x1 == 0 || y1 == 0 {
        return 0;
    }
    match sell {
        Asset::Mine => crate::num::mul_div(net, x1, y1),
        Asset::Ember => crate::num::mul_div(net, y1, x1),
    }
}
