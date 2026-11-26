//! MINE conservation as a state machine over the whole kernel (HANDOFF.md section 7, item 17):
//! no sequence of transactions creates or destroys MINE outside mining issuance and the
//! declared sinks.
//!
//! `invariants::check_block` already states this after every block, and `play` runs it. What
//! this file adds is the coverage that was missing: the byte-driven generator now reaches the
//! house bank, open books, raises, steps, returns, settlements, the payout queue, the daily
//! closes, the reward index, the Hearth and jackpot pools (`testkit::quick_params_house`), and
//! the conservation statement is made a second time here, directly on the supply fields and
//! the block's effects, so it does not rest on `check_block` alone.
//!
//! The statement, per block: `total_mine(after) = issued_mine(after)`; MINE in existence never
//! passes `all_mine + house.allocation`; `supply.mined` rises only by the `miners` of `Mined`
//! effects, `supply.treasury_credit` with it, `supply.burned` only by the `burned` of
//! `TablePaid` and `PotPaid` effects, `supply.embers_destroyed` only by `LastBatch`, and `genesis` and
//! `embers` never move. Everything else the block did moved MINE between places, which the
//! equality of the two totals already covers.

use mine_kernel::invariants::{issued_mine, total_mine};
use mine_kernel::num::Amount;
use mine_kernel::testkit::{play, quick_params_house, Reached};
use mine_kernel::{Effect, State};
use proptest::collection::vec;
use proptest::prelude::*;

fn scripts(most: usize) -> impl Strategy<Value = Vec<u8>> {
    vec(any::<u8>(), 0..most)
}

/// What one block's effects say was issued and destroyed, summed the way the statement reads
/// them: a second, independent reading of the same effects `check_block` reads.
fn ruled(effects: &[Effect]) -> (Amount, Amount, Amount) {
    let (mut mined, mut burned, mut destroyed) = (0, 0, 0);
    for effect in effects {
        match effect {
            Effect::Mined { miners, .. } => mined += miners,
            Effect::TablePaid { burned: b, .. }
            | Effect::PotPaid { burned: b, .. }
            | Effect::FeeBurned { amount: b, .. } => burned += b,
            Effect::LastBatch {
                embers_destroyed, ..
            } => destroyed += embers_destroyed,
            _ => {}
        }
    }
    (mined, burned, destroyed)
}

/// The conservation statement of this file's header, as a check on one block. Returns the
/// first thing that does not hold.
fn conserved(before: &State, after: &State, effects: &[Effect]) -> Result<(), String> {
    if matches!(effects, [Effect::BlockRefused(_)]) {
        return Ok(());
    }
    let (held, issued) = (total_mine(after), issued_mine(after));
    if held != issued {
        return Err(format!(
            "height {}: {} MINE in existence, {} issued",
            after.height, held, issued
        ));
    }
    let most = after.params.all_mine + after.params.house.allocation;
    if issued > most {
        return Err(format!(
            "height {}: {} issued, past the {} there is",
            after.height, issued, most
        ));
    }
    let (mined, burned, destroyed) = ruled(effects);
    let s0 = &before.supply;
    let s1 = &after.supply;
    if s1.genesis != s0.genesis || s1.embers != s0.embers {
        return Err(format!(
            "height {}: genesis or the Ember supply moved",
            after.height
        ));
    }
    let expected_credit = if after.params.treasury_equal_credit {
        let room = after
            .params
            .mined_cap
            .saturating_sub(after.params.faucet_reserve);
        s1.mined.min(room).saturating_sub(s0.mined.min(room))
    } else {
        0
    };
    if s1.mined != s0.mined + mined || s1.treasury_credit != s0.treasury_credit + expected_credit {
        return Err(format!(
            "height {}: mined moved by {}, the effects say {}; the treasury's credit moved otherwise",
            after.height,
            s1.mined.saturating_sub(s0.mined),
            mined
        ));
    }
    if s1.burned != s0.burned + burned {
        return Err(format!(
            "height {}: {} burned, the effects say {}",
            after.height,
            s1.burned.saturating_sub(s0.burned),
            burned
        ));
    }
    if s1.embers_destroyed != s0.embers_destroyed + destroyed {
        return Err(format!(
            "height {}: {} Embers destroyed, the effects say {}",
            after.height,
            s1.embers_destroyed.saturating_sub(s0.embers_destroyed),
            destroyed
        ));
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, max_shrink_iters: 2_000, failure_persistence: None,
        ..ProptestConfig::default() })]

    /// No sequence of blocks over the whole kernel — mining closes and checks, tables, the
    /// pool, staking, the forward, the house's books of every shape (alone, shared, hands,
    /// feeds, raises, steps, returns, settlements), the payout queue, the closes, the index,
    /// the Hearth — creates or destroys MINE outside mining issuance and the declared sinks.
    #[test]
    fn mine_is_conserved_over_every_block(data in scripts(90_000)) {
        let mut breach = None;
        let played = play(quick_params_house(), &data, 20_000, |before, _, after, effects| {
            if breach.is_none() {
                breach = conserved(before, after, effects).err();
            }
        });
        prop_assert!(played.is_ok(), "{:?}", played.err());
        prop_assert!(breach.is_none(), "{:?}", breach);
    }

    /// The same sequences on the shortened parameters with no house allocation: the books are
    /// still admitted against `k_min`, and what the house cannot pay waits in the queue, so
    /// the queue and its paying are exercised with no bankroll behind them.
    #[test]
    fn mine_is_conserved_with_an_empty_house_bank(data in scripts(60_000)) {
        let mut p = quick_params_house();
        p.house.allocation = 0;
        let mut breach = None;
        let played = play(p, &data, 20_000, |before, _, after, effects| {
            if breach.is_none() {
                breach = conserved(before, after, effects).err();
            }
        });
        prop_assert!(played.is_ok(), "{:?}", played.err());
        prop_assert!(breach.is_none(), "{:?}", breach);
    }
}

/// The generator is only a model of the money path if it reaches it. Over seeded scripts on the
/// funded house and on a house whose bank is nearly empty — where every win past the cash queues
/// and every loss refills it — every house flow happens many times.
#[test]
fn the_generator_reaches_the_house_flows() {
    let mut all = Reached::default();
    let mut funded = quick_params_house();
    funded.fee_router_enabled = false;
    let mut thin = funded.clone();
    thin.house.allocation = 0;
    let mut seed = 0x243f6a8885a308d3u64;
    for script in 0..400 {
        let data: Vec<u8> = (0..90_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        let params = if script % 2 == 0 {
            funded.clone()
        } else {
            thin.clone()
        };
        let (state, reached) =
            play(params, &data, 20_000, |_, _, _, _| {}).expect("a script broke");
        mine_kernel::invariants::check_state(&state).unwrap();
        all.blocks += reached.blocks;
        all.house_txs += reached.house_txs;
        all.house_settled += reached.house_settled;
        all.house_returned += reached.house_returned;
        all.house_stepped += reached.house_stepped;
        all.house_raised += reached.house_raised;
        all.jackpots += reached.jackpots;
        all.jackpot_ends += reached.jackpot_ends;
        all.hearth_given += reached.hearth_given;
        all.hearth_taken += reached.hearth_taken;
        all.house_claimed += reached.house_claimed;
        all.house_queue_paid += reached.house_queue_paid;
        all.house_closed += reached.house_closed;
    }
    println!("{all:?}");
    assert!(all.house_txs > 5_000, "{all:?}");
    assert!(
        all.house_settled > 500
            && all.house_returned > 50
            && all.house_stepped > 50
            && all.house_raised > 20,
        "{all:?}"
    );
    assert!(
        all.jackpots > 50 && all.jackpot_ends > 5 && all.hearth_given > 100,
        "{all:?}"
    );
    assert!(
        all.hearth_taken > 5
            && all.house_claimed > 5
            && all.house_queue_paid > 5
            && all.house_closed > 50,
        "{all:?}"
    );
}
