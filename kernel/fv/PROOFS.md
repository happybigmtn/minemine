# Bounded Kani Checks of 18 Helper Functions (`chain/kernel`)

This ledger records **bounded Kani checks of 18 helper functions** in `chain/kernel/src/kani_proofs.rs`, paired with unstubbed real-magnitude property tests (`1e22`–`1e26` wei) in `chain/kernel/tests/properties_real_magnitude.rs`.

- **Tooling:** Kani Rust Verifier `0.68.0` (CBMC `6.11.0`, CaDiCaL `3.0.0`, invoked via `cargo kani -Z stubbing`)
- **Scope:** Bounded Kani checks of 18 helper functions (`pub` / `pub(crate)`), NOT whole-kernel or full `u128` verification
- **Last verified commit:** `55e281d0964a6d40f5076663a8d080808d852c31`
- **Manifest & drift gate:** `chain/kernel/fv/check_manifest.py` (enforces source SHA-256 sync against `manifest.json` and rejects `kani::assume(false)`)

## Anti-Vacuity & Model-Sync Rules

1. Every harness calls helper functions directly from `chain/kernel/src/*.rs` (zero copied reference models).
2. Zero `kani::assume(false)` anywhere in `chain/kernel/src/`. Every `kani::assume` states explicit input bounds or state preconditions.
3. Under `-Z stubbing`, `11/18` harnesses stub `crate::num::checked_mul_div`, `1/18` (`spot_lp_add_remove_...`) additionally stubs `crate::spot::isqrt_product` to `unreachable!()`, and `store::fixed::FixedMap` compiles with `CAPACITY = 4` under `cfg(kani)`.

## Bounded Helper Harness Inventory

| # | Harness | Covered Helper Symbols | Exact Input Bounds & `-Z stubbing` Assumptions | Unwind | Status | Time |
|---|---|---|---|---|---|---|
| 1 | `mine_debit_credit_conserves_supply_and_unchecked_bounds` | `ledger::debit_account`, `State::credit`, `ledger::spendable_unchecked` | `<= ALL_MINE / 4`, `fresh <= mine`, `in_play <= checked` (no stub) | default | PASS | 25s |
| 2 | `fee_waterfall_d495_zero_burn_exact_conservation` | `FeeWaterfall::compute`, `split_staker_fees`, `FEE_BURN_BPS` | `gross_fee <= ALL_MINE`, `vault <= 50%`, `rebate <= 90%`; stub `checked_mul_div -> kani_checked_mul_div_bps_model` | default | PASS | 25s |
| 3 | `fee_router_d495_50_50_conservation_and_alternating_parity` | `fee_router::route_pools` | `fee1, fee2 <= ALL_MINE / 4`, `stream_epochs <= 1_008`, `lp_fee_share_bps == 0` (no stub) | default | PASS | 24s |
| 4 | `treasury_credit_shares_exact_conservation_no_overflow` | `mining::split_treasury_shares`, `Params::settled` | `amount <= ALL_MINE`; stub `checked_mul_div -> kani_checked_mul_div_treasury` | default | PASS | 913s |
| 5 | `loss_claim_bitset_injective_and_rejects_overflow_index` | `apply::loss_claim_slot` | Unbounded `u32` index (`FixedMap::CAPACITY = 4`) | default | PASS | 13s |
| 6 | `loss_claim_eligibility_and_vesting_isolation` | `apply::verify_loss_claim_eligibility`, `apply::apply_loss_claim_accounting`, `staking::apply_ve_lock_allocation` | Eligibility inputs `<= 2^32`, `amount <= 2^48`, `index < 2^31`; stub `checked_mul_div -> kani_checked_mul_div_u64` | default | PASS | 65s |
| 7 | `insider_vesting_lockstep_pro_rata_bound` | `mining::vest_amount` | `0 < total, cap <= 31`, `mined1 <= mined2 <= cap`; stub `checked_mul_div -> kani_checked_mul_div_u16` | default | PASS | 20s |
| 8 | `art_curve_monotonicity_mint_burn_and_no_arb` | `art::price_at`, `art::quote_mint_one`, `art::quote_burn_one`, `art::fee_split`, `art::fp_pow` | `max_active in 2..=3`, `p0 <= p_cap <= 64`, `fee_bps in {0,100,250,500}`; stub `checked_mul_div -> kani_checked_mul_div_art_curve` | 4 | PASS | 190s |
| 9 | `art_listing_fixed_and_curve_plus_settlement_conservation` | `art::effective_ask_price`, `art::current_curve_sell_bid`, `art::fee_split` | `p0 <= p_cap <= 64`, `active_supply in 1..=8`, `ask <= 64`, `buyer_max <= 128`; stub `checked_mul_div -> kani_checked_mul_div_u16` | default | PASS | 29s |
| 10 | `custody_quorum_distinct_owners_and_vote_lifecycle` | `custody::Quorum::valid`, `bit`, `met`, `apply_approval`, `apply_withdraw` | 5-signer quorum fixture, `FixedMap::CAPACITY = 4` (no stub) | 8 | PASS | 43s |
| 11 | `custody_rotate_48h_delay_expiry_window_and_2pct_daily_cap` | `custody::required_delay`, `validate_proposal_expiry`, `check_day_limit` | `now <= u64::MAX / 2`, `prev_day, amount, vault_bal <= 2^18`; stub `checked_mul_div -> kani_checked_mul_div_u32` | 4 | PASS | 22s |
| 12 | `custody_guardian_pause_only_and_terminal_proposal_no_revival` | `custody::check_slot_action_permitted`, `check_proposal_live`, `apply::check_bridge_active`, `bridge_burn_accounting` | Symbolic burn `<= ALL_MINE / 4` (no stub) | default | PASS | 11s |
| 13 | `house_and_vault_settlement_ceiling_and_fifo_conservation` | `house::check_settlement_ceiling`, `Vault::settle_stake_first`, `Vault::conserved` | Values `<= 2^48` (`returned <= 2^50`), `0..=1` FIFO entry, `FixedMap::CAPACITY = 4` (no stub) | 2 | PASS | 156s |
| 14 | `table_pool_division_exact_conservation` | `rules::divide_pool`, `rules::divide`, `rules::rake_of` | `pool <= 2^18`, `dust_per_seat <= 16`, 8-seat split; stub `checked_mul_div -> kani_checked_mul_div_u32` | 10 | PASS | 27s |
| 15 | `quoting_vault_liquidity_cap_and_pnl_accounting` | `quoting_vault::check_market_deploy`, `deploy_market_mine`, `apply_market_return` | Balances/caps/deltas `<= ALL_MINE / 4` (no stub) | default | PASS | 18s |
| 16 | `spot_genesis_1pct_depth_and_2pct_implied_mcap` | `spot::spot_price`, `Params::spot_genesis_total_mine`, `SpotAsset::GENESIS_ALL` | Seed in `(MINIMUM_LIQUIDITY, 2^62]`; stub `checked_mul_div -> kani_checked_mul_div_u128` | default | PASS | 18s |
| 17 | `spot_swap_k_monotonicity_and_fee_conservation` | `spot::quote_swap`, `spot::split_mine_fee` | `0 < reserves, amount <= 64`, discrete `fee_bps`; stub `checked_mul_div -> kani_checked_mul_div_u16` | default | PASS | 181s |
| 18 | `spot_lp_add_remove_conservation_min_liquidity_and_anti_jit_warmup` | `spot::compute_add_liquidity`, `apply_add_liquidity_pool`, `apply_mature_lp`, `apply_lp_fee_reward`, `apply_claim_lp_rewards`, `apply_remove_liquidity` | Reserves/lp `<= 2_048`, `fee_mine in 1..=18`; stub `checked_mul_div -> kani_checked_mul_div_spot_lp` and `isqrt_product -> kani_isqrt_product_unreachable` | default | PASS | 54s |

## What Is NOT Covered by Kani (and What Covers It)

- **Replaced/stubbed math:** Wide 256-bit `checked_mul_div` (`11/18` harnesses) and `isqrt_product` (`1/18` harness) are stubbed in CBMC, and `FixedMap` is shrunk to `CAPACITY = 4`.
- **Full `step_v1` dispatch, full `1e22`–`1e26` wei pools, multi-epoch Q96 accumulators, and hashing:** Kani does NOT verify `spot::clear`, `staking::settle_epoch`, `tables::settle`, multi-era halving dispatch, D-432 `grant` verified-loss refills, or SHA-256 Merkle proofs end-to-end.
- **Unstubbed real-magnitude coverage (`chain/kernel/tests/properties_real_magnitude.rs`):** Exercises those real unstubbed entry points at `1e22`–`1e26` wei under `Params::settled`; the real-magnitude `staking::settle_epoch` property test caught and fixed a multi-epoch Q96 floor-rounding bug (`mul_shift96_ceil_u128`) that bounded Kani checks did not see.
