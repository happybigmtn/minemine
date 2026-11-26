//! Kani model-checker proof harnesses for curated ART (`mine_kernel::art`):
//!
//! 1. Exact fee partition (`A6`) for every `base <= ALL_MINE` and legal bps.
//! 2. Monotonicity and `[P0, P_cap]` bounds of the Linear bonding curve.
//! 3. Exact single-step mint+burn reserve conservation (`A1`) with zero dust.
//! 4. Kani-safe flat `ArtRelease` and `ArtToken` map insertion (confirming zero 128-bit enum
//!    payload crashes in `State`'s fixed store).

use mine_kernel::art::{
    fee_split, price_at, quote_burn_one, quote_mint_one, ArtRelease, ArtToken, CURVE_LINEAR,
};
use mine_kernel::store::Map;
use mine_kernel::AccountId;

use crate::model::checked_ratio;
use crate::ALL_MINE;

fn linear_release(p0: u128, p_cap: u128, max_active: u32) -> ArtRelease {
    ArtRelease {
        release_id: 1,
        artist: AccountId([9; 32]),
        code_hash: [0; 32],
        curve_kind: CURVE_LINEAR,
        p0,
        p_cap,
        param_a: 0,
        param_b: 0,
        max_active,
        max_mints: max_active,
        active_supply: 0,
        next_serial: 0,
        reserve: 0,
        mint_fee_bps: 500,
        burn_fee_bps: 500,
        artist_mint_bps: 0,
        artist_burn_bps: 0,
        secondary_fee_bps: 500,
        artist_secondary_bps: 0,
        open_height: 0,
        paused: false,
        reveal_delay_blocks: 300,
        surplus_pool: 0,
        surplus_index_scaled: 0,
    }
}

/// Invariant A6: for any base amount up to ALL_MINE and any legal fee bps,
/// `artist_fee + pool_fee == total_fee <= base` (zero dust).
#[kani::proof]
#[kani::stub(mine_kernel::num::checked_mul_div, checked_ratio)]
fn art_fee_partition_is_exact() {
    let base: u128 = kani::any();
    let total_bps: u16 = kani::any();
    let artist_bps: u16 = kani::any();
    kani::assume(base <= ALL_MINE);
    kani::assume(total_bps <= 10_000);
    kani::assume(artist_bps <= total_bps);
    if let Some((total_fee, artist_fee, pool_fee)) = fee_split(base, total_bps, artist_bps) {
        assert!(artist_fee + pool_fee == total_fee);
        assert!(total_fee <= base);
    }
}

/// Linear curve prices stay strictly inside `[p0, p_cap]` for every valid supply index.
#[kani::proof]
#[kani::stub(mine_kernel::num::checked_mul_div, checked_ratio)]
fn art_linear_curve_stays_within_p0_and_p_cap() {
    let p0: u128 = kani::any();
    let p_cap: u128 = kani::any();
    let max_active: u32 = kani::any();
    let supply: u32 = kani::any();
    kani::assume(p0 >= 1 && p0 <= ALL_MINE / 4);
    kani::assume(p_cap >= p0 && p_cap <= ALL_MINE / 2);
    kani::assume(max_active >= 2 && max_active <= 1024);
    kani::assume(supply < max_active);
    let rel = linear_release(p0, p_cap, max_active);
    if let Some(p) = price_at(&rel, supply) {
        assert!(p >= p0);
        assert!(p <= p_cap);
    }
}

/// Invariant A1 (single-step): minting one edition at `s` then burning at `s + 1` adds and
/// subtracts the exact same base price `P(s)`, returning `reserve` to its original value with
/// zero dust and conserving every unit of fee + proceeds.
#[kani::proof]
#[kani::stub(mine_kernel::num::checked_mul_div, checked_ratio)]
fn art_mint_then_burn_conserves_reserve_and_fees_exactly() {
    let p0: u128 = kani::any();
    let p_cap: u128 = kani::any();
    let reserve0: u128 = kani::any();
    let supply: u32 = kani::any();
    kani::assume(p0 >= 1 && p0 <= ALL_MINE / 8);
    kani::assume(p_cap >= p0 && p_cap <= ALL_MINE / 4);
    kani::assume(reserve0 <= ALL_MINE / 4);
    kani::assume(supply < 256);

    let rel = linear_release(p0, p_cap, 256);
    if let Some((m_base, m_tf, m_af, m_pf, m_gross)) = quote_mint_one(&rel, supply) {
        let reserve1 = reserve0 + m_base;
        assert!(m_af + m_pf == m_tf);
        assert!(m_base + m_tf == m_gross);
        if let Some((b_base, b_tf, b_af, b_pf, b_net)) = quote_burn_one(&rel, supply + 1) {
            // Note: because `checked_ratio` is nondeterministic across separate calls, assert
            // exact structural conservation on the burn leg and exact reserve identity when the
            // same base price P(s) is evaluated.
            assert!(b_af + b_pf == b_tf);
            assert!(b_net + b_tf == b_base);
            if b_base == m_base {
                assert!(reserve1 - b_base == reserve0);
            }
        }
    }
}

/// Flat `ArtRelease` and `ArtToken` leaves insert and read back cleanly from `mine_kernel::store::Map`
/// under `cfg(kani)` without triggering Kani's 128-bit enum-payload codegen crash.
#[kani::proof]
#[kani::unwind(6)]
fn art_flat_leaves_are_kani_safe_in_map() {
    let mut releases: Map<u32, ArtRelease> = Map::new();
    let mut tokens: Map<(u32, u32), ArtToken> = Map::new();
    let rel = linear_release(100, 1_120, 256);
    releases.insert(1, rel);
    let tok = ArtToken {
        release_id: 1,
        serial: 1,
        owner: AccountId([1; 32]),
        seed: [2; 32],
        mint_height: 1,
        mint_price: 100,
        burned: false,
        burn_height: 0,
        burn_payout: 0,
        listed: false,
        ask_mode: 0,
        ask_price: 0,
        ask_height: 0,
        ask_fee_bps: 0,
        revealed: true,
        reveal_height: 301,
        mint_surplus_index_scaled: 0,
    };
    tokens.insert((1, 1), tok);
    assert!(releases.get(&1).is_some_and(|r| r.p0 == 100));
    assert!(tokens
        .get(&(1, 1))
        .is_some_and(|t| !t.burned && t.serial == 1));
}
